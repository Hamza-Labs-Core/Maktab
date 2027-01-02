import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { BROWSER_HEADERS, WEBSITE_URL, checkShell, checkWebsite } from "../scripts/check-live.ts";
import { minifyCss, stageRelease } from "../scripts/stage-release.ts";
import { BASE_FACES, sealPack, WEIGHTS_FACES } from "../scripts/build-pack.ts";
import { brotliCompressSync, brotliDecompressSync, constants } from "node:zlib";
import { stagedLauncher } from "../../../tests/web/measure-transfer.ts";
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
  const immutable = true;
  return { ASSETS, MANIFEST: { ...DEFAULT_MANIFEST, assets: {
    ...DEFAULT_MANIFEST.assets,
    "/assets/maktab-web.js": { contentType: "text/javascript", immutable },
    "/assets/style.css": { contentType: "text/css", immutable },
    "/assets/maktab-web_bg.wasm": { contentType: "application/wasm", immutable },
    "/assets/fonts/ui-ar-en.woff2": { contentType: "font/woff2", immutable },
    "/assets/packs/base-doc-pack.br": { contentType: "application/octet-stream", immutable },
  } } };
}

function assertSecurityHeaders(res: Response): void {
  assert.equal(res.headers.get("Content-Security-Policy"), STRICT_CSP);
  assert.equal(res.headers.get("Referrer-Policy"), "no-referrer");
  assert.equal(res.headers.get("X-Content-Type-Options"), "nosniff");
  assert.equal(res.headers.get("X-Robots-Tag"), "noindex");
}

describe("maktab edge-gateway anonymous static host", () => {
  const baseStore = {
    "/index.html": { body: "<!doctype html><html lang='ar' dir='rtl'></html>", etag: '"html-v1"' },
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

  it("serves GET and HEAD for `/` and allowlisted unhashed assets with exact MIME, cache, and CSP", async () => {
    let upstream = "";
    let seenCookie: string | null = "unset";
    const env = makeMockEnv(baseStore, (req) => {
      upstream = new URL(req.url).pathname;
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
    assert.equal(upstream, "/index.html");
    assert.equal((await handleRequest(new Request("https://" + CANONICAL_HOST + "/index.html"), env)).status, 404);
    assert.equal(rootRes.headers.get("Content-Type"), "text/html; charset=utf-8");
    assert.equal(rootRes.headers.get("Cache-Control"), "public, no-cache, no-transform");
    assert.equal(rootRes.headers.get("ETag"), '"html-v1"');
    assertSecurityHeaders(rootRes);

    // HEAD preserves headers with empty body.
    const headRes = await handleRequest(
      new Request(`https://${CANONICAL_HOST}/assets/maktab-web_bg.wasm`, { method: "HEAD" }),
      env,
    );
    assert.equal(headRes.status, 200);
    assert.equal(headRes.headers.get("Content-Type"), "application/wasm");
    assert.equal(headRes.headers.get("Cache-Control"), "no-cache");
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
    assert.equal(fontRes.headers.get("Cache-Control"), "no-cache");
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
    assert.equal(notMod.headers.get("Cache-Control"), "public, no-cache, no-transform");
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
      "https://maktab.hamzalabs.dev/",
      `http://${CANONICAL_HOST}/`,
      `https://${CANONICAL_HOST}:8443/`,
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
    const skewedEnv = makeMockEnv({ "/index.html": baseStore["/index.html"] });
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

  it("wrangler.shell.toml binds only ASSETS with run_worker_first and zero R2/KV/D1/auth bindings", () => {
    const raw = readFileSync(new URL("../wrangler.shell.toml", import.meta.url), "utf8");
    const active = raw
      .split(/\r?\n/)
      .filter((line) => !line.trimStart().startsWith("#"))
      .join("\n");
    assert.match(active, /^workers_dev = false$/m);
    assert.match(active, /^preview_urls = false$/m);
    assert.match(active, /\[observability\]\r?\nenabled = false/m);
    assert.match(active, /^binding = "ASSETS"$/m);
    assert.match(active, /^run_worker_first = true$/m);
    assert.match(active, /^not_found_handling = "none"$/m);
    assert.match(active, /^html_handling = "none"$/m);
    assert.doesNotMatch(active, /r2_buckets|kv_namespaces|d1_databases|\[vars\]/);
  });
});

it("stages a fully pinned launcher, measures every byte source and keeps the previous release reachable", async () => {
  const root = mkdtempSync(join(tmpdir(), "maktab-"));
  const dir = join(root, "public");
  const hash = (data: Buffer) => createHash("sha256").update(data).digest("hex");
  try {
    const js = join(root, "maktab-web.js");
    writeFileSync(js, 'export default function init() { return "maktab-web_bg.wasm" }');
    writeFileSync(join(root, "maktab-web_bg.wasm"), Buffer.from("0061736d01000000", "hex"));
    const first = stageRelease(root, dir);
    writeFileSync(js, 'export default function init() { return 2 }');
    const second = stageRelease(root, dir);
    const html = readFileSync(join(dir, "index.html"), "utf8");
    assert.ok(html.includes(hash(readFileSync(join(dir, "manifest.json")))));
    assert.ok(second.release && second.protocolVersion === 1);
    // Only what a browser needs is sent: no space at the start of a line, no notes, and no more in the page or the manifest.
    const lines = (text: string) => text.split(/\r?\n/).map(line => line.trim());
    const own = readFileSync(new URL("../../../crates/maktab-web/index.html", import.meta.url), "utf8");
    assert.doesNotMatch(html, /^[ \t]/m);
    assert.equal(lines(html).length, lines(own).length);
    assert.deepEqual(lines(html).filter(line => !/\/assets\/|manifest-sha256/.test(line)), lines(own).filter(line => !/\/assets\/|manifest-sha256/.test(line)));
    assert.equal(readFileSync(join(dir, "manifest.json"), "utf8"), JSON.stringify(second) + "\n");
    assert.doesNotMatch(readFileSync(join(dir, second.launcher.find(path => path.includes("/launcher."))!), "utf8"), /^\s*\/\//m);
    assert.notDeepEqual(first.launcher, second.launcher);
    const env = { MANIFEST: second, ASSETS: { async fetch(req: Request) {
      return new Response(readFileSync(join(dir, new URL(req.url).pathname)));
    } } };
    for (const path of new Set([...first.launcher, ...second.launcher])) {
      const response = await handleRequest(new Request("https://" + CANONICAL_HOST + path), env);
      assert.equal(response.status, 200);
      assert.equal(response.headers.get("cache-control"), "public, max-age=31536000, immutable");
      const digest = hash(Buffer.from(await response.arrayBuffer()));
      assert.equal(digest, second.assets[path].sha256);
      assert.ok(path.includes(digest.slice(0, 12)));
      if (second.launcher.includes(path) && /\/(style|launcher|icon)\./.test(path)) assert.ok(html.includes(path));
    }
    for (const [path, cache] of [["/", "public, no-cache, no-transform"], ["/manifest.json", "no-cache"]]) {
      const response = await handleRequest(new Request("https://" + CANONICAL_HOST + path), env);
      assert.equal(response.headers.get("cache-control"), cache);
    }
    // The license of the font is not loaded with the page, but the style says where it is.
    const style = readFileSync(join(dir, second.launcher.find(path => path.includes("/style."))!), "utf8");
    const [, holder, terms] = /^\/\* Alexandria: (Copyright .+) SIL Open Font License 1\.1, (\/assets\/\S+) \*\/\n/.exec(style)!;
    assert.ok(!second.launcher.includes(terms!));
    const license = await handleRequest(new Request("https://" + CANONICAL_HOST + terms), env);
    assert.equal(license.status, 200);
    assert.match(license.headers.get("content-type")!, /^text\/plain/);
    const said = await license.text();
    assert.equal(said, readFileSync(new URL("../../../crates/maktab-web/fonts/alexandria-OFL.txt", import.meta.url), "utf8"));
    assert.ok(said.startsWith(holder!) && said.includes("SIL OPEN FONT LICENSE Version 1.1"));
    const icon = second.launcher.find(path => path.includes("/icon."))!;
    assert.equal(second.assets[icon].contentType, "image/svg+xml");
    assert.ok(html.includes(`<link rel="icon" type="image/svg+xml" href="${icon}">`));
    const measured = stagedLauncher(dir);
    assert.deepEqual(measured.map(x => x.path), ["/", "/manifest.json", ...second.launcher]);
    for (const font of measured.filter(x => x.kind === "ui-font")) {
      assert.equal(font.encodedBytes, readFileSync(join(dir, font.path)).length);
    }
    second.launcher.push("/assets/nosos.123456789abc.wasm");
    writeFileSync(join(dir, "manifest.json"), JSON.stringify(second));
    assert.throws(() => stagedLauncher(dir), /Unexpected eager/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("stages a regional release with sharing for its own host, and never into the preview", async () => {
  const root = mkdtempSync(join(tmpdir(), "maktab-"));
  const host = "eu.maktab.qa.hamzalabs.dev";
  const stage = (dir: string, live: boolean, name?: string) => stageRelease(root, join(root, dir), undefined, live, name);
  try {
    writeFileSync(join(root, "maktab-web.js"), "export default function init() {}");
    writeFileSync(join(root, "maktab-web_bg.wasm"), Buffer.from("0061736d01000000", "hex"));
    // The preview has neither sharing nor another host, and its manifest does not change.
    const preview = stage("preview", false);
    assert.equal(preview.host, CANONICAL_HOST);
    assert.ok(!("live" in preview) && !("pageSha256" in preview));
    assert.ok(!Object.keys(preview.assets).some(path => path.includes("/live-")));
    for (const wrong of ["me.maktab.hamzalabs.dev", "blobs.eu.maktab.hamzalabs.dev", "eu.maktab.hamzalabs.dev.example", "*"])
      assert.throws(() => stage("wrong", true, wrong), /Unknown host/);
    assert.throws(() => stage("regional", false, host), /MAKTAB_LIVE=1/);
    assert.throws(() => stage("preview", true, host), /another host/);
    assert.equal(JSON.parse(readFileSync(join(root, "preview/manifest.json"), "utf8")).host, CANONICAL_HOST);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("checks the published preview against the staged files, and the website's own address", async () => {
  const root = mkdtempSync(join(tmpdir(), "maktab-"));
  const dir = join(root, "public");
  try {
    writeFileSync(join(root, "maktab-web.js"), "export default function init() {}");
    writeFileSync(join(root, "maktab-web_bg.wasm"), Buffer.from("0061736d01000000", "hex"));
    const manifest = stageRelease(root, dir);
    const served: string[] = [];
    const get = (url: string) => {
      served.push(new URL(url).pathname);
      return handleRequest(new Request(url), { MANIFEST: manifest, ASSETS: { async fetch(req) {
        return new Response(readFileSync(join(dir, new URL(req.url).pathname)));
      } } });
    };
    assert.deepEqual(await checkShell(dir, get), []);
    assert.deepEqual(served, Object.keys(manifest.assets));

    // Each kind of wrong answer is reported for the asset that has it.
    const style = manifest.launcher.find(path => path.includes("/style."))!;
    const problems = (change: (good: Response) => Response) => checkShell(dir, async url => {
      const good = await get(url);
      return new URL(url).pathname === style ? change(good) : good;
    });
    const without = (name: string) => (good: Response) => {
      good.headers.delete(name);
      return good;
    };
    for (const [change, found] of [
      [(good: Response) => new Response("other", good), "SHA-256"],
      [(good: Response) => new Response(good.body, { status: 404, headers: good.headers }), "status"],
      [without("content-type"), "content-type"],
      [without("cache-control"), "cache-control"],
      [without("content-security-policy"), "content-security-policy"],
      [without("referrer-policy"), "referrer-policy"],
      [without("x-content-type-options"), "x-content-type-options"],
      [without("x-robots-tag"), "x-robots-tag"],
    ] as const) {
      const reported = await problems(change);
      assert.equal(reported.length, 1, reported.join("\n"));
      assert.ok(reported[0].startsWith(`${style}: ${found} is `), reported[0]);
    }
    // A script added to the page on the way is reported. Cloudflare adds one only for
    // browsers, so the live check has to look like a browser.
    assert.match(BROWSER_HEADERS["User-Agent"], /^Mozilla\/5\.0 .*Chrome\//);
    assert.match(BROWSER_HEADERS.Accept, /^text\/html,/);
    const beacon = '<script src="https://static.cloudflareinsights.com/beacon.min.js"></script></body>';
    const added = await checkShell(dir, async url => {
      const good = await get(url);
      if (new URL(url).pathname !== "/") return good;
      return new Response((await good.text()).replace("</body>", beacon), good);
    });
    assert.equal(added.length, 2, added.join("\n"));
    assert.equal(added[0], "/: not in the staged page: " + beacon);
    assert.match(added[1], /^\/: SHA-256 is /);

    const offline = await checkShell(dir, async () => { throw Error("no such host"); });
    assert.equal(offline.length, Object.keys(manifest.assets).length);

    // The website passes; the preview, an error or no answer at its address does not.
    const website = readFileSync(new URL("../../../website/index.html", import.meta.url), "utf8");
    const answer = (body: string, status = 200) => async (url: string) => {
      assert.equal(url, WEBSITE_URL);
      return new Response(body, { status });
    };
    assert.deepEqual(await checkWebsite(website, answer(website)), []);
    for (const bad of [answer(readFileSync(join(dir, "index.html"), "utf8")), answer(website, 500),
      async () => { throw Error("no answer"); }]) {
      assert.equal((await checkWebsite(website, bad)).length, 1);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("fails closed on ASSETS errors, HTML fallbacks and every HEAD error", async () => {
  const base = "https://" + CANONICAL_HOST;
  const { MANIFEST } = makeMockEnv({});
  for (const method of ["GET", "HEAD"]) {
    for (const [path, status] of [["/?secret", 400], ["/unknown", 404], ["/", 502],
      ["/assets/maktab-web_bg.wasm", 404], ["/assets/fonts/ui-ar-en.woff2", 404],
      ["/assets/style.css", 404], ["/assets/maktab-web.js", 404], ["/manifest.json", 404]] as const) {
      const response = await handleRequest(new Request(base + path, { method }), {
        MANIFEST, ASSETS: { async fetch() {
          if (path === "/") throw Error("private detail");
          return new Response("<html>fallback</html>", { headers: { "content-type": "TEXT/HTML; charset=utf-8" } });
        } },
      });
      assert.equal(response.status, status);
      assertSecurityHeaders(response);
      assert.equal(response.headers.get("cache-control"), "no-store");
      assert.match(response.headers.get("content-type")!, /^text\/plain/);
      if (method === "HEAD") assert.equal(response.body, null);
      assert.doesNotMatch(await response.text(), /private|html|secret/);
    }
  }
});

it("builds font pack containers with the exact layout the worker parses and verifies", () => {
  const data = [Buffer.from("synthetic-face-one"), Buffer.from("face-two"), Buffer.from("signs")];
  const tags = [1, 2, 9];
  const faces = BASE_FACES.map((input, index) => ({ input, data: data[index] }));
  const built = sealPack("base", 1, 7, faces);
  assert.deepEqual(sealPack("base", 1, 7, faces).compressed, built.compressed);
  const raw = built.raw;
  const digest = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");
  // Head: magic, schema, pack, version, face count.
  assert.equal(raw.subarray(0, 4).toString("latin1"), "MKFP");
  assert.deepEqual([raw.readUInt16LE(4), raw.readUInt8(6), raw.readUInt32LE(7), raw.readUInt8(11)], [1, 1, 7, 3]);
  // 48-byte records: family, weight, italic, index, offset, length, SHA-256.
  let offset = 12 + 3 * 48;
  data.forEach((face, index) => {
    const at = 12 + index * 48;
    assert.deepEqual(
      [raw.readUInt8(at), raw.readUInt16LE(at + 1), raw.readUInt8(at + 3), raw.readUInt32LE(at + 4),
        raw.readUInt32LE(at + 8), raw.readUInt32LE(at + 12)],
      [tags[index], 400, 0, 0, offset, face.length]);
    assert.equal(raw.subarray(at + 16, at + 48).toString("hex"), digest(face));
    assert.deepEqual(raw.subarray(offset, offset + face.length), face);
    offset += face.length;
  });
  assert.equal(offset, raw.length, "faces are contiguous and nothing trails them");
  // The descriptor pins both the compressed and the raw bytes.
  const baseline = brotliCompressSync(raw, { params: {
    [constants.BROTLI_PARAM_QUALITY]: 9,
    [constants.BROTLI_PARAM_LGWIN]: 22,
    [constants.BROTLI_PARAM_SIZE_HINT]: raw.length,
  } });
  assert.ok(built.compressed.length <= baseline.length);
  assert.deepEqual(brotliDecompressSync(built.compressed), raw);
  assert.deepEqual(built.descriptor, { id: "base", schema: 1, version: 7, brLen: built.compressed.length,
    rawLen: raw.length, brSha256: digest(built.compressed), rawSha256: digest(raw) });
  // The Base pack is exactly the two regular faces office layout depends on, and the signs.
  assert.deepEqual(BASE_FACES.map(face => [face.family, face.weight, face.italic]),
    [["Carlito", 400, false], ["Noto Naskh Arabic", 400, false], ["Nosos Symbols", 400, false]]);
  // Bold Arabic is in the Base pack: that font is variable.
  assert.deepEqual(WEIGHTS_FACES.map(face => [face.family, face.weight, face.italic]), [["Carlito", 700, false]]);
  for (const face of [...BASE_FACES, ...WEIGHTS_FACES]) assert.match(face.sha256, /^[0-9a-f]{64}$/);
});

it("stages lazy engine workers and packs outside the launcher and pins every module", () => {
  const stage = readFileSync(new URL("../scripts/stage-release.ts", import.meta.url), "utf8");
  // The shell reads worker and pack paths only from the integrity-checked manifest.
  assert.match(stage, /integrity: "sha256-" \+ digest/);
  assert.match(stage, /globalThis\.maktabManifest = Object\.freeze\(\{ json: await response\.text\(\), sha256: hex \}\)/);
  assert.match(stage, /if \(entry\.includes\('"\.\/'\)\) throw Error\("Unpinned worker import/);
  for (const engine of ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"]) {
    const entry = readFileSync(new URL(`../../../crates/maktab-wasm/js/${engine}.mjs`, import.meta.url), "utf8");
    // One static graph per engine: its own glue, its own WASM and the shared bootstrap.
    const specifiers = [...entry.matchAll(/"(\.\/[^"]+)"/g)].map(match => match[1]).sort();
    assert.deepEqual(specifiers, ["./bootstrap.mjs", `./maktab-wasm-${engine}.js`, `./maktab-wasm-${engine}_bg.wasm`]);
    assert.doesNotMatch(entry, /importScripts|https?:|location|searchParams/);
    // The WASM is fetched under a full digest that staging fills in.
    assert.equal(entry.split('"sha256-WASM_DIGEST"').length, 2);
  }
  assert.match(stage, /if \(entry\.includes\("WASM_DIGEST"\)\) throw Error\("Unpinned worker WASM digest/);
  assert.match(stage, /"sha256-" \+ Buffer\.from\(assets\[wasmPath\]\.sha256!, "hex"\)\.toString\("base64"\)/);
  const bootstrap = readFileSync(new URL("../../../crates/maktab-wasm/js/bootstrap.mjs", import.meta.url), "utf8");
  assert.doesNotMatch(bootstrap, /\bimport\b|https?:|console\.|\.message|\.stack/);
  assert.match(bootstrap, /postMessage\(\{ fatal: "bootstrap" \}\)/);
  // The bootstrap refuses to start without a well-formed digest and never lets the
  // glue fetch the WASM unchecked.
  assert.match(bootstrap, /fetch\(wasm, \{ integrity, credentials: "omit" \}\)/);
  assert.match(bootstrap, /init\(\{ module_or_path: await response\.arrayBuffer\(\) \}\)/);
  assert.doesNotMatch(bootstrap, /module_or_path: wasm\b/);
  // Committed default manifest and HTML agree on the release the workers are built for.
  const html = readFileSync(new URL("../../../crates/maktab-web/index.html", import.meta.url), "utf8");
  const frame = readFileSync(new URL("../../../crates/maktab-protocol/src/web/frame.rs", import.meta.url), "utf8");
  const release = /name="maktab-release" content="([^"]+)"/.exec(html)![1];
  assert.equal(DEFAULT_MANIFEST.release, release);
  assert.ok(frame.includes(`pub const WEB_RELEASE: &str = "${release}";`));
});

it("minifies staged CSS safely without corrupting selectors, calc(), or strings", () => {
  const sample = `
    /* header comment */
    .a :hover, .b > span {
      width: calc(100% - 12px);
      margin: 0/*sep*/auto;
      content: "a ; b : /* keep */ { }";
    }
    @media (min-width: 768px) {
      .c :focus { color: red; }
    }
  `;
  assert.equal(
    minifyCss(sample),
    '.a :hover,.b>span{width:calc(100% - 12px);margin:0 auto;content:"a ; b : /* keep */ { }"}@media (min-width: 768px){.c :focus{color:red}}'
  );
});
