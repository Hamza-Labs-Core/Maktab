/**
 * S01-02 browser contract: lazy engine workers, the externalized Base font pack, its
 * IndexedDB cache, frame presentation and worker recovery, in all three engines.
 *
 * Runs against the staged release through the real edge gateway handler. Fixtures are
 * synthetic. Traps are injected on the wire by this test server, so the release
 * binaries carry no test hook.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer, type IncomingHttpHeaders } from "node:http";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Browser, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import {
  COLD_DOCUMENT_BUDGET_BYTES, evaluateColdDocumentBudget, stagedDocument, stagedLauncher, WORKER_ENGINES,
} from "./measure-transfer.ts";
import { watchLifecycle } from "./lifecycle.ts";

const dir = "workers/edge-gateway/public";
const fixture = JSON.parse(readFileSync(new URL("./fixtures/pack-rtl.json", import.meta.url), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const pack = manifest.packs[0];
const sentinel = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
const firstText = fixture.latinLine + "\n" + fixture.arabicLine;
const textFile = (name: string, text: string) => ({ name, mimeType: "text/plain", buffer: Buffer.from(text) });

interface Served { path: string; bytes: number; status: number; headers: IncomingHttpHeaders }

/** The staged gateway behind a local transport, with switches for failure injection. */
async function serve(t: TestContext) {
  const state = { served: [] as Served[], blockPack: false, traps: [] as number[] };
  const server = createServer(async (req, res) => {
    const path = req.url!;
    const entry: Served = { path, bytes: 0, status: 0, headers: req.headers };
    if (path !== "/favicon.ico") state.served.push(entry);
    if (state.blockPack && path === pack.path) {
      entry.status = 503;
      res.writeHead(503);
      res.end();
      return;
    }
    let injected = false;
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + path, { method: req.method }), {
      ASSETS: { async fetch(request) {
        const asset = new URL(request.url).pathname;
        let raw = readFileSync(join(dir, asset));
        if (asset === manifest.workers.nosos && state.traps.length) {
          injected = true;
          const after = String(state.traps.shift());
          raw = Buffer.concat([raw, Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after))]);
        }
        if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
        return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
      } },
    });
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    // An injected script must not be reused for the next worker generation.
    if (injected) headers["cache-control"] = "no-store";
    entry.bytes = body.length;
    entry.status = response.status;
    res.writeHead(response.status, headers);
    res.end(body);
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { state, origin: "http://127.0.0.1:" + address.port };
}

async function open(browser: Browser, origin: string) {
  const context = await browser.newContext({
    locale: "en-US", viewport: { width: 1440, height: 1100 }, reducedMotion: "reduce", acceptDownloads: true,
  });
  const page = await context.newPage();
  watchLifecycle(page, browser.browserType().name() + " workers.spec");
  const log: string[] = [];
  const external: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  page.on("request", request => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external };
}

const panel = (page: Page, attrs: Record<string, string>) => page.locator("#enginePanel" +
  Object.entries(attrs).map(([name, value]) => `[data-engine-${name}="${value}"]`).join(""));
const attr = (page: Page, name: string) => page.locator("#enginePanel").getAttribute("data-engine-" + name);

/** The worker is ready and at least one frame was drawn to the shell canvas. */
async function presented(page: Page, attrs: Record<string, string> = {}) {
  await page.locator("#enginePanel" + Object.entries({ status: "ready", ...attrs })
    .map(([name, value]) => `[data-engine-${name}="${value}"]`).join("") + ':not([data-engine-frames="0"])').waitFor();
}

async function openText(page: Page, name: string, text: string) {
  await page.locator("#fileInput").setInputFiles(textFile(name, text));
  await page.locator("#editorSurface").waitFor();
}

async function closeDocument(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

async function setLang(page: Page, lang: string) {
  if (await page.evaluate(() => document.documentElement.lang) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction(l => document.documentElement.lang === l, lang);
}

/** Keys and value sizes of the public pack cache. */
function cache(page: Page): Promise<{ keys: string[]; sizes: number[] }> {
  return page.evaluate(({ name, store }) => new Promise(resolve => {
    const request = indexedDB.open(name);
    // Never create the database from the test: the shell must be the one to do it.
    request.onupgradeneeded = () => request.transaction!.abort();
    request.onerror = event => {
      event.preventDefault();
      resolve({ keys: [], sizes: [] });
    };
    request.onsuccess = () => {
      const db = request.result;
      if (!db.objectStoreNames.contains(store)) {
        db.close();
        resolve({ keys: [], sizes: [] });
        return;
      }
      const tx = db.transaction(store, "readonly");
      const keys = tx.objectStore(store).getAllKeys();
      const values = tx.objectStore(store).getAll();
      tx.oncomplete = () => {
        db.close();
        resolve({ keys: keys.result as string[], sizes: values.result.map((value: ArrayBuffer) => value.byteLength) });
      };
    };
  }), { name: fixture.packDatabase, store: fixture.packStore });
}

async function cached(page: Page, sizes: number[]) {
  for (let attempt = 0; attempt < 100; attempt++) {
    const found = await cache(page);
    if (JSON.stringify(found.sizes) === JSON.stringify(sizes)) return found;
    await page.waitForTimeout(100);
  }
  assert.deepEqual((await cache(page)).sizes, sizes);
  return cache(page);
}

function pixels(page: Page) {
  return page.evaluate(() => {
    const canvas = document.querySelector("#engineCanvas") as HTMLCanvasElement;
    const data = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height).data;
    const colors = new Set<string>();
    for (let i = 0; i < data.length && colors.size < 4096; i += 4) {
      colors.add([data[i], data[i + 1], data[i + 2], data[i + 3]].join(","));
    }
    const at = (x: number, y: number) => [...data.slice((y * canvas.width + x) * 4, (y * canvas.width + x) * 4 + 4)];
    return { width: canvas.width, height: canvas.height, colors: [...colors], strip: at(40, 1) };
  });
}

function assertRedacted(log: string[]) {
  assert.doesNotMatch(log.join("\n"), /TOP_SECRET_DOCUMENT_BODY|VAULT_KEY_XYZ|مرحبا|Hello Maktab|مسودة/);
  // Structured telemetry carries no stack, exception text or asset URL, and every
  // line is one flat object of short allowlisted values.
  const telemetry = log.filter(line => line.startsWith("{") && line.includes('"event"'));
  assert.ok(telemetry.length > 0);
  for (const line of telemetry) {
    assert.doesNotMatch(line, /RuntimeError|unreachable|\/assets\/|\.js:\d+/);
    for (const value of Object.values(JSON.parse(line))) {
      assert.ok(typeof value === "number" || (typeof value === "string" && value.length <= 64), line);
    }
  }
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " loads one engine and the Base pack lazily, caches the pack and presents frames", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { context, page, log, external } = await open(browser, origin);
    const lazy = (path: string) => /\/assets\/(worker-|maktab-wasm-|pack-)/.test(path);

    // The cold launcher fetches no engine and no document font pack.
    assert.deepEqual(state.served.filter(x => lazy(x.path)), []);
    assert.equal((await cache(page)).keys.length, 0);

    await openText(page, fixture.sampleFilename, firstText);
    await presented(page, { generation: "1", fonts: "network" });
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.en.ready);
    assert.equal(await page.locator("#engineRetry").isVisible(), false);
    assert.equal(await page.locator("#engineRecover").isVisible(), false);

    // Exactly one engine graph and one pack were fetched, each exactly once.
    const fetched = state.served.filter(x => lazy(x.path));
    assert.ok(fetched.every(x => x.status === 200));
    assert.equal(new Set(fetched.map(x => x.path)).size, fetched.length);
    for (const other of WORKER_ENGINES.filter(x => x !== "nosos")) {
      assert.ok(!fetched.some(x => x.path.includes(other)), other + " must not load for a text document");
    }
    for (const part of ["worker-nosos.", "worker-boot.", "maktab-wasm-nosos.", "maktab-wasm-nosos_bg."]) {
      assert.equal(fetched.filter(x => x.path.includes(part)).length, 1, part);
    }
    // The pack request is a plain anonymous GET of the pinned path: no query, range,
    // credentials or referrer, and nothing derived from the document.
    const packRequests = state.served.filter(x => x.path === pack.path);
    assert.equal(packRequests.length, 1);
    for (const header of ["cookie", "authorization", "range", "referer"]) {
      assert.equal(packRequests[0].headers[header], undefined, header);
    }
    assert.equal(packRequests[0].bytes, pack.brLen);
    assert.ok(!state.served.some(x => /[?#]/.test(x.path)));
    assert.deepEqual(external, []);
    assert.deepEqual(await context.cookies(), []);

    // Launcher, one engine and the Base pack together stay inside the cold budget.
    const total = state.served.reduce((sum, x) => sum + x.bytes, 0);
    assert.ok(total <= COLD_DOCUMENT_BUDGET_BYTES, "cold first document transferred " + total + " bytes");
    const staged = evaluateColdDocumentBudget([...stagedLauncher(dir), ...stagedDocument(dir, "nosos")]);
    assert.ok(staged.ok, staged.violations.join(", "));

    // Pixels: an opaque white page, opaque ink and the translucent accent strip, all
    // straight alpha. A premultiplication mistake would darken or lighten the strip.
    const image = await pixels(page);
    assert.ok(image.width > 0 && image.height > 0);
    assert.ok(image.colors.includes("255,255,255,255"), "page");
    assert.ok(image.colors.includes("32,32,48,255"), "ink");
    const [r, g, b, a] = image.strip;
    assert.ok(Math.abs(r - 37) <= 3 && Math.abs(g - 99) <= 3 && Math.abs(b - 235) <= 3 && Math.abs(a - 128) <= 2,
      "accent strip " + image.strip.join(","));
    assert.match(await attr(page, "mode") ?? "", /^(bitmap|straight_rgba8)$/);

    // Semantics are projected as text nodes, never as markup.
    const mirror = page.locator("#engineSemantics");
    assert.equal(await mirror.locator("#engine-node-0").textContent(), firstText);
    assert.equal(await mirror.locator("*").count(), 1);

    // The verified pack is stored once under its schema, pack, version and digest.
    const stored = await cached(page, [pack.brLen]);
    assert.deepEqual(stored.keys, [`${pack.schema}/${pack.id}/${pack.version}/${pack.brSha256}`]);

    // Status text follows the language switch.
    await setLang(page, "ar");
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.ar.ready);
    await setLang(page, "en");

    // A committed edit reaches the worker as one acknowledged operation and repaints.
    const frames = Number(await attr(page, "frames"));
    const edited = fixture.mixedText + " " + sentinel + " <b>x</b>";
    await page.locator("#editorSurface").fill(edited);
    await panel(page, { rev: "1", sync: "true", drafts: "false" }).waitFor();
    await page.waitForFunction(before => Number(document.querySelector("#enginePanel")!
      .getAttribute("data-engine-frames")) > before, frames);
    assert.equal(await mirror.locator("#engine-node-0").textContent(), edited);
    assert.equal(await mirror.locator("#engine-node-0").getAttribute("dir"), "rtl");
    assert.equal(await mirror.locator("b").count(), 0, "worker text is never parsed as markup");

    // A second document in the same tab reuses the worker assets and the pack in memory.
    const before = state.served.length;
    await page.locator("#btnCloseDoc").click();
    await page.getByRole("alertdialog").getByText("Discard edits").click();
    await page.locator("#btnOpenTop:focus").waitFor();
    assert.equal(await mirror.textContent(), "", "the previous document leaves the mirror");
    await openText(page, "second.txt", fixture.latinLine);
    await presented(page, { fonts: "memory" });
    assert.deepEqual(state.served.slice(before).filter(x => x.path === pack.path), []);
    await closeDocument(page);

    // After a reload the pack comes from IndexedDB, rehashed, with no network request.
    await page.reload();
    await page.locator("#btnOpenMain").waitFor();
    const reloaded = state.served.length;
    await openText(page, "third.txt", fixture.arabicLine);
    await presented(page, { fonts: "cache" });
    assert.deepEqual(state.served.slice(reloaded).filter(x => x.path === pack.path), []);
    assert.equal(await mirror.locator("#engine-node-0").getAttribute("dir"), "rtl");
    await closeDocument(page);

    // A corrupt cache entry is evicted and the pinned pack is fetched again, once.
    await page.evaluate(({ name, store, key, size }) => new Promise<void>((resolve, reject) => {
      const request = indexedDB.open(name);
      request.onsuccess = () => {
        const db = request.result;
        const tx = db.transaction(store, "readwrite");
        tx.objectStore(store).put(new Uint8Array(size).buffer, key);
        tx.oncomplete = () => { db.close(); resolve(); };
        tx.onerror = () => reject(Error("write failed"));
      };
    }), { name: fixture.packDatabase, store: fixture.packStore, key: stored.keys[0], size: pack.brLen });
    await page.reload();
    await page.locator("#btnOpenMain").waitFor();
    const corrupted = state.served.length;
    await openText(page, "fourth.txt", fixture.latinLine);
    await presented(page, { fonts: "network" });
    assert.equal(state.served.slice(corrupted).filter(x => x.path === pack.path).length, 1);
    await cached(page, [pack.brLen]);
    await closeDocument(page);

    // Every engine has its own worker and none of them pulls in a sibling.
    for (const app of WORKER_ENGINES) {
      const mark = state.served.length;
      await page.locator('[data-app="' + app + '"]').click();
      await page.locator("#editorSurface").waitFor();
      await presented(page);
      const loaded = state.served.slice(mark).filter(x => lazy(x.path)).map(x => x.path);
      if (app !== "nosos") assert.ok(loaded.some(path => path.includes(`maktab-wasm-${app}_bg.`)), app);
      for (const other of WORKER_ENGINES.filter(x => x !== app)) {
        assert.ok(!loaded.some(path => path.includes(other)), app + " loaded " + other);
      }
      const staged = evaluateColdDocumentBudget([...stagedLauncher(dir), ...stagedDocument(dir, app)]);
      assert.ok(staged.ok, app + ": " + staged.violations.join(", "));
      await closeDocument(page);
    }

    assert.deepEqual(external, []);
    assert.match(log.join("\n"), /worker\.start/);
    assert.match(log.join("\n"), /pack\.verify/);
    assertRedacted(log);
  });

  test(name + " keeps the input when the Base pack is unavailable and recovers on retry", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    state.blockPack = true;

    await openText(page, fixture.sampleFilename, firstText);
    await panel(page, { status: "fonts-unavailable" }).waitFor();
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.en.fontsUnavailable);
    assert.equal(await page.locator("#engineRetry").innerText(), fixture.locales.en.retry);
    await setLang(page, "ar");
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.ar.fontsUnavailable);
    assert.equal(await page.locator("#engineRetry").innerText(), fixture.locales.ar.retry);
    await setLang(page, "en");
    // The document is still open and editable in the shell. Nothing was cached.
    assert.equal(await page.locator("#editorSurface").inputValue(), firstText);
    assert.equal(await page.locator("#editorSurface").evaluate((el: HTMLTextAreaElement) => el.readOnly), false);
    assert.deepEqual((await cache(page)).sizes, []);
    assert.equal(await attr(page, "frames"), "0");

    state.blockPack = false;
    await page.locator("#engineRetry").click();
    await presented(page, { fonts: "network" });
    assert.equal(await page.locator("#engineRetry").isVisible(), false);
    assert.equal(await page.locator("#engineSemantics #engine-node-0").textContent(), firstText);
    await cached(page, [pack.brLen]);
    assert.match(log.join("\n"), /pack\.verify/);
    assertRedacted(log);
  });

  test(name + " restarts a trapped worker once and replays to the same document", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    // Hello, Install, Open, Describe, Paint and Release come first: the seventh
    // message is the first edit.
    state.traps = [7];

    await openText(page, fixture.sampleFilename, firstText);
    await presented(page);
    const edited = firstText + "\n" + fixture.mixedText;
    await page.locator("#editorSurface").fill(edited);
    await panel(page, { generation: "2", status: "ready" }).waitFor();
    // The trap raced the acknowledgement. If the edit was still unacknowledged it is
    // held as a pending draft and applied only on an explicit choice.
    if (await attr(page, "drafts") === "true") {
      assert.equal(await page.locator("#engineRecover").innerText(), fixture.locales.en.recoverEdits);
      await page.locator("#engineRecover").click();
    }
    await panel(page, { generation: "2", status: "ready", rev: "1", drafts: "false", sync: "true" }).waitFor();
    assert.equal(await page.locator("#engineSemantics #engine-node-0").textContent(), edited);
    assert.equal(await page.locator("#editorSurface").inputValue(), edited);
    assert.equal(await page.locator("#engineRetry").isVisible(), false);
    await presented(page, { generation: "2" });
    // The second generation loaded the pinned worker again and the pack from memory.
    assert.equal(state.served.filter(x => x.path === manifest.workers.nosos).length, 2);
    assert.equal(state.served.filter(x => x.path === pack.path).length, 1);

    assert.match(log.join("\n"), /worker\.trap/);
    assert.match(log.join("\n"), /worker\.replay/);
    assertRedacted(log);
  });

  test(name + " stops after a second trap, offers a local recovery copy and restarts on retry", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    // Both the first worker and its automatic replacement trap during startup.
    state.traps = [2, 2];

    await openText(page, fixture.sampleFilename, firstText);
    await panel(page, { status: "stopped", generation: "2" }).waitFor();
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.en.stopped);
    assert.equal(await page.locator("#engineRetry").innerText(), fixture.locales.en.retry);
    assert.equal(await page.locator("#engineRecover").innerText(), fixture.locales.en.recoverEdits);
    await setLang(page, "ar");
    assert.equal(await page.locator("#engineStatus").innerText(), fixture.locales.ar.stopped);
    assert.equal(await page.locator("#engineRecover").innerText(), fixture.locales.ar.recoverEdits);
    await setLang(page, "en");
    // No restart loop: exactly two workers were started.
    await page.waitForTimeout(500);
    assert.equal(state.served.filter(x => x.path === manifest.workers.nosos).length, 2);
    assert.equal(await page.locator("#editorSurface").inputValue(), firstText);

    // The recovery copy is a local download that holds the original bytes.
    const [download] = await Promise.all([page.waitForEvent("download"), page.locator("#engineRecover").click()]);
    assert.equal(download.suggestedFilename(), "maktab-recovery.bin");
    const bundle = readFileSync(await download.path());
    assert.ok(bundle.includes(Buffer.from(firstText)));
    assert.equal(JSON.parse(bundle.subarray(0, bundle.indexOf(10)).toString()).format, "plain_text");

    await page.locator("#engineRetry").click();
    await presented(page, { generation: "3" });
    assert.equal(await page.locator("#engineSemantics #engine-node-0").textContent(), firstText);
    assert.equal(state.served.filter(x => x.path === manifest.workers.nosos).length, 3);
    assert.match(log.join("\n"), /worker\.trap/);
    assertRedacted(log);
  });

  test(name + " reports edits that do not reach the preview and recovers by discard or checkpoint", async t => {
    const { origin } = await serve(t);
    // TEMP experiment: accessibility work on the page during the journal fill.
    const variant = process.env.MAKTAB_A11Y_VARIANT ?? "baseline";
    const browser = await engine.launch(variant === "no-renderer-a11y" && name === "chromium"
      ? { args: ["--disable-renderer-accessibility"] } : {});
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const editor = page.locator("#editorSurface");
    const mirror = page.locator("#engineSemantics #engine-node-0");
    /** Commit a value the way a paste does, without typing it key by key. */
    const commit = (value: string) => editor.evaluate((el: HTMLTextAreaElement, text) => {
      el.value = text;
      const probe = (window as unknown as { probe?: { input: number } }).probe;
      if (probe) probe.input = performance.now();
      el.dispatchEvent(new InputEvent("input", { bubbles: true }));
    }, value);
    // Whole-text replacements fill the 8 MiB edit journal one acknowledged edit at a
    // time, until the shell refuses to queue the next one. Each stays under the
    // 192 KiB command limit, so one commit is one edit and the document stays small.
    const body = (letter: string) => letter + "maktab preview line\n".repeat(9000) + letter;
    const texts = [body("a"), body("b")];
    const rev = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-rev"));
    /** Commit until an edit is refused. Returns the refused text and the last accepted one. */
    // Per-edit timings, split into committing the text and waiting for the worker's answer,
    // so a slow engine shows which half costs the time.
    const timings: { commit: number; wait: number }[] = [];
    const stages = { toPost: 0, inWorker: 0, toRev: 0, edits: 0 };
    const report = () => {
      const sum = (key: "commit" | "wait") => Math.round(timings.reduce((t, x) => t + x[key], 0));
      const worst = Math.round(Math.max(...timings.map(x => x.commit + x.wait)));
      console.error("[timing] " + name + " journal fill: " + timings.length + " edits, commit "
        + sum("commit") + " ms, wait " + sum("wait") + " ms, slowest edit " + worst + " ms");
      timings.length = 0;
    };
    // TEMP: input to first post, post to first reply, reply to revision change, per edit.
    const stage = async () => {
      const at = await page.evaluate(() => {
        const p = (window as unknown as { probe: { input: number; post: number[]; reply: number[]; rev: number } }).probe;
        const post = p.post.find(t => t >= p.input) ?? NaN;
        const reply = p.reply.find(t => t >= post) ?? NaN;
        const result = { toPost: post - p.input, inWorker: reply - post, toRev: p.rev - reply };
        p.post.length = 0;
        p.reply.length = 0;
        return result;
      });
      if ([at.toPost, at.inWorker, at.toRev].every(Number.isFinite)) {
        stages.toPost += at.toPost;
        stages.inWorker += at.inWorker;
        stages.toRev += at.toRev;
        stages.edits++;
      }
    };
    const stageReport = async () => {
      const lt = await page.evaluate(() => {
        const p = (window as unknown as { probe: { longtask: number; longest: number } }).probe;
        return { total: Math.round(p.longtask), longest: Math.round(p.longest) };
      });
      const r = (x: number) => Math.round(x);
      console.error("[timing] " + name + " stages over " + stages.edits + " edits: input to post " + r(stages.toPost)
        + " ms, post to reply " + r(stages.inWorker) + " ms, reply to rev " + r(stages.toRev)
        + " ms; main-thread long tasks " + lt.total + " ms, longest " + lt.longest + " ms");
    };
    const fill = async (from: number) => {
      let accepted = "";
      for (let i = from; i < from + 80; i++) {
        const before = await rev();
        const start = performance.now();
        await commit(texts[i % 2]);
        const committed = performance.now();
        // Poll on a timer, not on animation frames, which headless browsers may throttle.
        const refused = await page.waitForFunction(before => {
          const state = document.querySelector("#enginePanel")!;
          if (state.getAttribute("data-engine-sync") === "false") return "refused";
          return Number(state.getAttribute("data-engine-rev")) > before ? "accepted" : false;
        }, before, { polling: 50 }).then(handle => handle.jsonValue());
        timings.push({ commit: committed - start, wait: performance.now() - committed });
        if (refused === "accepted") await stage();
        if (refused === "refused") {
          report();
          await stageReport();
          return { refused: texts[i % 2], accepted, next: i + 1 };
        }
        accepted = texts[i % 2];
      }
      report();
      throw new Error("The edit journal never filled");
    };

    console.error("[timing] " + name + " a11y variant " + variant);
    if (variant === "mirror-none") await page.addStyleTag({ content: "#engineSemantics { display: none !important; }" });
    if (variant === "status-off") {
      // Keep the status regions from being live: no role, aria-live off, re-applied as they change.
      await page.evaluate(() => {
        const quiet = () => document.querySelectorAll("[role=status], [aria-live]").forEach(el => {
          if (el.getAttribute("role") === "status") el.removeAttribute("role");
          if (el.getAttribute("aria-live") !== "off") el.setAttribute("aria-live", "off");
        });
        quiet();
        new MutationObserver(quiet).observe(document.body,
          { subtree: true, childList: true, attributes: true, attributeFilter: ["role", "aria-live"] });
      });
    }
    // TEMP probes: where one edit's round trip spends its time inside the page.
    await page.evaluate(() => {
      const probe = { input: 0, post: [] as number[], reply: [] as number[], rev: 0, longtask: 0, longest: 0,
        postAbs: [] as number[], replyAbs: [] as { at: number; bitmap: boolean }[],
        handle: { bitmap: 0, other: 0 }, longtasks: 0,
        loaf: { n: 0, total: 0, render: 0, layout: 0, scripts: 0, worst: 0 } };
      const abs = () => performance.timeOrigin + performance.now();
      Object.assign(window, { probe });
      const post = Worker.prototype.postMessage;
      Worker.prototype.postMessage = function (...args: unknown[]) {
        probe.post.push(performance.now());
        probe.postAbs.push(abs());
        return (post as (...a: unknown[]) => void).apply(this, args);
      };
      const slot = Object.getOwnPropertyDescriptor(Worker.prototype, "onmessage")!;
      Object.defineProperty(Worker.prototype, "onmessage", {
        configurable: true,
        get() { return slot.get!.call(this); },
        set(fn) {
          slot.set!.call(this, fn && function (this: Worker, ev: MessageEvent) {
            probe.reply.push(performance.now());
            const bitmap = ev.data?.payload instanceof ImageBitmap;
            probe.replyAbs.push({ at: abs(), bitmap });
            const t = performance.now();
            try { return fn.call(this, ev); } finally { probe.handle[bitmap ? "bitmap" : "other"] += performance.now() - t; }
          });
        },
      });
      new MutationObserver(() => { probe.rev = performance.now(); })
        .observe(document.querySelector("#enginePanel") ?? document.body,
          { attributes: true, attributeFilter: ["data-engine-rev"], subtree: true });
      try {
        new PerformanceObserver(list => {
          for (const entry of list.getEntries()) {
            probe.longtask += entry.duration;
            probe.longtasks++;
            probe.longest = Math.max(probe.longest, entry.duration);
          }
        }).observe({ type: "longtask" });
      } catch { /* longtask is Chromium-only */ }
      try {
        // Long animation frames: where rendering time goes (style and layout, paint, scripts).
        new PerformanceObserver(list => {
          for (const e of list.getEntries() as any[]) {
            probe.loaf.n++;
            probe.loaf.total += e.duration;
            probe.loaf.worst = Math.max(probe.loaf.worst, e.duration);
            if (e.renderStart) probe.loaf.render += e.startTime + e.duration - e.renderStart;
            if (e.styleAndLayoutStart) probe.loaf.layout += e.startTime + e.duration - e.styleAndLayoutStart;
            for (const sc of e.scripts ?? []) probe.loaf.scripts += sc.duration;
          }
        }).observe({ type: "long-animation-frame" });
      } catch { /* Chromium-only */ }
    });
    await openText(page, fixture.sampleFilename, fixture.latinLine);
    await presented(page, { generation: "1" });
    for (const id of ["#engineUnsynced", "#engineDiscard", "#engineCheckpointNote", "#engineCheckpoint"]) {
      assert.equal(await page.locator(id).isVisible(), false, id);
    }

    // TEMP worker probe: split each message's handling inside the worker realm into
    // queueing, painting (OffscreenCanvas), posting and the rest (receive copy + WASM).
    const engineWorker = page.workers().find(w => /\/assets\/worker-/.test(w.url()))!;
    assert.ok(engineWorker, "engine worker");
    await engineWorker.evaluate(() => {
      const g = self as unknown as Record<string, any>;
      const p = { n: 0, queued: 0, handler: 0, paint: 0, post: 0, worst: 0, first: [] as number[], last: [] as number[],
        since: performance.timeOrigin + performance.now(), recv: [] as number[], sent: [] as { at: number; bitmap: boolean }[] };
      const abs = () => performance.timeOrigin + performance.now();
      g.workerProbe = p;
      const time = (target: any, key: string, bucket: "paint" | "post") => {
        const original = target[key];
        target[key] = function (this: unknown, ...args: unknown[]) {
          const t = performance.now();
          try { return original.apply(this, args); } finally { p[bucket] += performance.now() - t; }
        };
      };
      time(OffscreenCanvasRenderingContext2D.prototype, "putImageData", "paint");
      time(OffscreenCanvas.prototype, "transferToImageBitmap", "paint");
      time(OffscreenCanvas.prototype, "getContext", "paint");
      time(g, "postMessage", "post");
      const send = g.postMessage;
      g.postMessage = function (this: unknown, message: any, ...rest: unknown[]) {
        p.sent.push({ at: abs(), bitmap: message?.payload instanceof ImageBitmap });
        return send.call(this, message, ...rest);
      };
      const handler = g.onmessage;
      g.onmessage = function (this: unknown, ev: MessageEvent) {
        p.recv.push(abs());
        const t = performance.now();
        p.queued += Math.max(0, t - ev.timeStamp);
        try { return handler.call(this, ev); } finally {
          const d = performance.now() - t;
          p.handler += d;
          p.worst = Math.max(p.worst, d);
          (p.n < 3 ? p.first : p.last).push(Math.round(d));
          if (p.last.length > 3) p.last.shift();
          p.n++;
        }
      };
    });
    // A refused edit is reported instead of being dropped silently.
    const first = await fill(0);
    {
      const w = await engineWorker.evaluate(() => (self as unknown as Record<string, any>).workerProbe);
      const r = (x: number) => Math.round(x);
      // Cross-context transit on one clock: page post -> worker receive, worker post -> page receive.
      const pg = await page.evaluate(() => {
        const p = (window as unknown as { probe: { postAbs: number[]; replyAbs: { at: number; bitmap: boolean }[] } }).probe;
        const q = p as unknown as { handle: { bitmap: number; other: number }; longtasks: number; loaf: Record<string, number> };
        return { postAbs: p.postAbs, replyAbs: p.replyAbs, visibility: document.visibilityState, focus: document.hasFocus(),
          handle: q.handle, longtasks: q.longtasks, loaf: q.loaf };
      });
      const posts = pg.postAbs.filter(t => t >= w.since);
      const replies = pg.replyAbs.filter(x => x.at >= w.sent[0]?.at);
      const med = (xs: number[]) => xs.length ? Math.round([...xs].sort((a, b) => a - b)[xs.length >> 1]) : NaN;
      const toWorker = w.recv.slice(0, posts.length).map((t: number, i: number) => t - posts[i]);
      const back = { bitmap: [] as number[], other: [] as number[] };
      w.sent.slice(0, replies.length).forEach((x: { at: number; bitmap: boolean }, i: number) => {
        back[x.bitmap ? "bitmap" : "other"].push(replies[i].at - x.at);
      });
      const sum = (xs: number[]) => Math.round(xs.reduce((a, b) => a + b, 0));
      console.error("[timing] " + name + " transit: page->worker " + toWorker.length + " msgs sum " + sum(toWorker)
        + " ms median " + med(toWorker) + "; worker->page bitmap " + back.bitmap.length + " msgs sum " + sum(back.bitmap)
        + " ms median " + med(back.bitmap) + ", other " + back.other.length + " msgs sum " + sum(back.other)
        + " ms median " + med(back.other) + "; visibility " + pg.visibility + ", focus " + pg.focus);
      const r0 = (x: number) => Math.round(x);
      console.error("[timing] " + name + " page handlers: bitmap " + r0(pg.handle.bitmap) + " ms, other "
        + r0(pg.handle.other) + " ms; long tasks " + pg.longtasks + "; long animation frames " + pg.loaf.n
        + " total " + r0(pg.loaf.total) + " ms (render " + r0(pg.loaf.render) + ", style and layout "
        + r0(pg.loaf.layout) + ", scripts " + r0(pg.loaf.scripts) + "), worst " + r0(pg.loaf.worst) + " ms");
      console.error("[timing] " + name + " in worker over " + w.n + " messages: queued " + r(w.queued)
        + " ms, handler " + r(w.handler) + " ms (paint " + r(w.paint) + ", post " + r(w.post)
        + ", wasm and copies " + r(w.handler - w.paint - w.post) + "), slowest " + r(w.worst)
        + " ms, first " + w.first.join("/") + " ms, last " + w.last.join("/") + " ms");
    }
    assert.notEqual(first.accepted, "");
    const filled = await rev();
    await panel(page, { status: "ready", sync: "false", drafts: "false" }).waitFor();
    await page.locator("#engineUnsynced").waitFor();
    assert.equal(await page.locator("#engineUnsynced").innerText(), fixture.locales.en.unsynced);
    assert.equal(await page.locator("#engineDiscard").innerText(), fixture.locales.en.discardEdits);
    assert.equal(await page.locator("#engineCheckpointNote").innerText(), fixture.locales.en.checkpointNote);
    assert.equal(await page.locator("#engineCheckpoint").innerText(), fixture.locales.en.checkpoint);
    assert.equal(await page.locator("#engineDiscard").isEnabled(), true);
    await setLang(page, "ar");
    assert.equal(await page.locator("#engineUnsynced").innerText(), fixture.locales.ar.unsynced);
    assert.equal(await page.locator("#engineDiscard").innerText(), fixture.locales.ar.discardEdits);
    assert.equal(await page.locator("#engineCheckpoint").innerText(), fixture.locales.ar.checkpoint);
    await setLang(page, "en");
    // The preview still shows what the worker holds, and the editor what was typed.
    const shown = (await mirror.textContent())!;
    assert.ok(shown.length > 0 && first.accepted.startsWith(shown));
    assert.equal(await editor.evaluate((el: HTMLTextAreaElement, text) => el.value === text, first.refused), true);

    // Discard: the editor goes back to the worker's text and both sides agree.
    await page.locator("#engineDiscard").click();
    await panel(page, { status: "ready", sync: "true", generation: "1", rev: String(filled) }).waitFor();
    assert.equal(await editor.evaluate((el: HTMLTextAreaElement, text) => el.value === text, first.accepted), true);
    assert.equal(await page.locator("#engineUnsynced").isVisible(), false);
    assert.equal(await page.locator("#engineDiscard").isVisible(), false);
    // Small edits still fit what is left of the journal.
    await commit(first.accepted + " again");
    await panel(page, { rev: String(filled + 1), sync: "true" }).waitFor();

    // Checkpoint: the session reopens from the editor text, which nothing changes.
    await commit(first.refused);
    await panel(page, { status: "ready", sync: "false", rev: String(filled + 1) }).waitFor();
    await page.locator("#engineUnsynced").waitFor();
    await page.locator("#engineCheckpoint").click();
    await presented(page, { generation: "2", rev: "0", sync: "true", drafts: "false" });
    assert.equal(await editor.evaluate((el: HTMLTextAreaElement, text) => el.value === text, first.refused), true);
    assert.equal(await page.locator("#engineUnsynced").isVisible(), false);
    assert.equal(await page.locator("#engineDiscard").isVisible(), false);
    assert.equal(await page.locator("#engineCheckpoint").isVisible(), false);
    const reopened = (await mirror.textContent())!;
    assert.ok(reopened.length > 0 && first.refused.startsWith(reopened));
    // The journal started over, so the next edit is acknowledged as the first one.
    await commit(first.refused + "!");
    await panel(page, { generation: "2", rev: "1", sync: "true" }).waitFor();

    assert.match(log.join("\n"), /worker\.start/);
    assertRedacted(log);
  });
}
