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
import { breakWorker, holdWorker, pressRecoverWhileItGetsReady } from "./scene-kit.ts";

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

/** What a screen reader adds to the name of a button. */
const described = (page: Page, id: string) => page.locator(id).evaluate(el =>
  (el.getAttribute("aria-describedby") ?? "").split(" ").map(id => document.getElementById(id)?.textContent).join(" "));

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
      // A new Nosos document is edited on the page, so the plain surface may be hidden.
      await page.locator("#editorView.active").waitFor();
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
    assert.equal(await described(page, "#engineRecover"), fixture.locales.en.stopped);
    assert.equal(await described(page, "#engineRetry"), fixture.locales.en.stopped);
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

  test(name + " typing in a note while the worker starts again moves no button of the recovery", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    await openText(page, fixture.sampleFilename, "Note");
    await presented(page, { generation: "1" });
    let text = "Note";
    for (const width of [900, 390]) {
      await holdWorker(page);
      await page.locator("#editorSurface").fill(text += " one");
      await page.setViewportSize({ width, height: 720 });
      const { go } = await breakWorker(page);
      assert.equal(await described(page, "#engineDiscard"), await page.locator("#engineStatus").textContent());
      // This waits behind the edit that was lost, and the bar has a long text for it.
      await page.locator("#editorSurface").fill(text += " two");
      await pressRecoverWhileItGetsReady(page, go, fixture.locales.en.unsynced);
      await panel(page, { status: "ready", drafts: "false", sync: "true" }).waitFor();
      await page.waitForFunction(
        wanted => document.querySelector("#engineSemantics #engine-node-0")?.textContent === wanted, text);
    }
    assertRedacted(log);
  });

  test(name + " reports edits that do not reach the preview and recovers by discard or checkpoint", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log } = await open(browser, origin);
    const editor = page.locator("#editorSurface");
    const mirror = page.locator("#engineSemantics #engine-node-0");
    /** Commit a value the way a paste does, without typing it key by key. */
    const commit = (value: string) => editor.evaluate((el: HTMLTextAreaElement, text) => {
      el.value = text;
      el.dispatchEvent(new InputEvent("input", { bubbles: true }));
    }, value);
    // Whole-text replacements fill the 8 MiB edit journal one acknowledged edit at a
    // time, until the shell refuses to queue the next one. Each stays under the
    // 192 KiB command limit, so one commit is one edit and the document stays small.
    const body = (letter: string) => letter + "maktab preview line\n".repeat(9000) + letter;
    const texts = [body("a"), body("b")];
    const rev = async () => Number(await page.locator("#enginePanel").getAttribute("data-engine-rev"));
    /** Commit until an edit is refused. Returns the refused text and the last accepted one. */
    const fill = async (from: number) => {
      let accepted = "";
      for (let i = from; i < from + 80; i++) {
        const before = await rev();
        await commit(texts[i % 2]);
        const refused = await page.waitForFunction(before => {
          const state = document.querySelector("#enginePanel")!;
          if (state.getAttribute("data-engine-sync") === "false") return "refused";
          return Number(state.getAttribute("data-engine-rev")) > before ? "accepted" : false;
        }, before).then(handle => handle.jsonValue());
        if (refused === "refused") return { refused: texts[i % 2], accepted, next: i + 1 };
        accepted = texts[i % 2];
      }
      throw new Error("The edit journal never filled");
    };

    await openText(page, fixture.sampleFilename, fixture.latinLine);
    await presented(page, { generation: "1" });
    for (const id of ["#engineUnsynced", "#engineDiscard", "#engineCheckpointNote", "#engineCheckpoint"]) {
      assert.equal(await page.locator(id).isVisible(), false, id);
    }

    // A refused edit is reported instead of being dropped silently.
    const first = await fill(0);
    assert.notEqual(first.accepted, "");
    const filled = await rev();
    await panel(page, { status: "ready", sync: "false", drafts: "false" }).waitFor();
    await page.locator("#engineUnsynced").waitFor();
    assert.equal(await page.locator("#engineUnsynced").innerText(), fixture.locales.en.unsynced);
    assert.equal(await page.locator("#engineDiscard").innerText(), fixture.locales.en.discardEdits);
    assert.equal(await page.locator("#engineCheckpointNote").innerText(), fixture.locales.en.checkpointNote);
    assert.equal(await page.locator("#engineCheckpoint").innerText(), fixture.locales.en.checkpoint);
    assert.equal(await page.locator("#engineDiscard").isEnabled(), true);
    assert.equal(await described(page, "#engineDiscard"), fixture.locales.en.unsynced);
    assert.equal(await described(page, "#engineCheckpoint"), fixture.locales.en.checkpointNote);
    await setLang(page, "ar");
    assert.equal(await page.locator("#engineUnsynced").innerText(), fixture.locales.ar.unsynced);
    assert.equal(await page.locator("#engineDiscard").innerText(), fixture.locales.ar.discardEdits);
    assert.equal(await page.locator("#engineCheckpoint").innerText(), fixture.locales.ar.checkpoint);
    await setLang(page, "en");
    // The preview still shows what the worker holds, and the editor what was typed.
    const shown = (await mirror.textContent())!;
    assert.ok(shown.length > 0 && first.accepted.startsWith(shown));
    assert.equal(await editor.evaluate((el: HTMLTextAreaElement, text) => el.value === text, first.refused), true);

    // Discard: the editor goes back to the worker's text and both sides agree. It
    // is put into the editor, never into another field that has focus meanwhile.
    await page.evaluate(() => {
      const probe = document.createElement("input");
      probe.id = "focusProbe";
      document.body.append(probe);
      probe.focus();
    });
    await page.locator("#engineDiscard").dispatchEvent("click");
    assert.equal(await page.locator("#focusProbe").inputValue(), "");
    await page.evaluate(() => document.querySelector("#focusProbe")?.remove());
    await panel(page, { status: "ready", sync: "true", generation: "1", rev: String(filled) }).waitFor();
    assert.equal(await editor.evaluate((el: HTMLTextAreaElement, text) => el.value === text, first.accepted), true);
    assert.equal(await page.locator("#engineUnsynced").isVisible(), false);
    assert.equal(await page.locator("#engineDiscard").isVisible(), false);
    // Small edits still fit what is left of the journal.
    await commit(first.accepted + " again");
    await panel(page, { rev: String(filled + 1), sync: "true" }).waitFor();

    // Discarding while a word is composed: the text under the word is another one now, so
    // the word waits in the box. A save works meanwhile, and says it is not in the file.
    await commit(first.refused);
    await panel(page, { status: "ready", sync: "false", rev: String(filled + 1) }).waitFor();
    await editor.evaluate((el: HTMLTextAreaElement) => {
      el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true, data: "" }));
    });
    await page.locator("#engineDiscard").dispatchEvent("click");
    await panel(page, { status: "ready", sync: "true", rev: String(filled + 1) }).waitFor();
    await editor.evaluate((el: HTMLTextAreaElement, value) => {
      el.value = value;
      el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "word" }));
    }, first.refused + "word");
    await page.locator("#draftReview").waitFor({ state: "visible" });
    assert.equal(await page.locator("#draftText").textContent(), "word");
    const [note] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.equal(readFileSync(await note.path(), "utf8"), first.accepted + " again");
    await page.locator("#statusFile").getByText(
      "Download offered. Your last entry, shown in the box, is not in the file.", { exact: true }).waitFor();
    await page.locator("#draftDiscard").click();
    await page.locator("#draftReview").waitFor({ state: "hidden" });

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

test("chromium a shared original keeps its hidden formulas when it is saved",async t=>{
  const {pack}=await import("../../workers/cloud-server/tests/office.ts");
  const {origin}=await serve(t), browser=await chromium.launch();
  t.after(()=>browser.close());
  const {page}=await open(browser,origin);
  await page.route(/\/live-(files|engine)\.mjs$/,route=>route.fulfill({
    contentType:"text/javascript",body:readFileSync("crates/maktab-web/js/"+new URL(route.request().url()).pathname.slice(1))
  }));
  const ns="http://schemas.openxmlformats.org/", main=ns+"spreadsheetml/2006/main", links=ns+"officeDocument/2006/relationships";
  const type=(part:string,kind:string)=>`<Override PartName="/xl/${part}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.${kind}+xml"/>`;
  const rels=(...all:string[][])=>`<Relationships xmlns="${ns}package/2006/relationships">${all.map(([id,kind,target])=>`<Relationship Id="${id}" Type="${links}/${kind}" Target="${target}"/>`).join("")}</Relationships>`;
  const font='<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border/></borders>';
  const xf='<xf numFmtId="0" fontId="0" fillId="0" borderId="0"';
  const original=Buffer.from(pack({
    "[Content_Types].xml":`<Types xmlns="${ns}package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>${type("workbook","sheet.main")}${type("styles","styles")}${type("worksheets/sheet1","worksheet")}${type("worksheets/sheet2","worksheet")}</Types>`,
    "_rels/.rels":rels(["r","officeDocument","xl/workbook.xml"]),
    "xl/workbook.xml":`<workbook xmlns="${main}" xmlns:r="${links}"><sheets><sheet name="S" sheetId="1" r:id="a"/><sheet name="Open" sheetId="2" r:id="c"/></sheets></workbook>`,
    "xl/_rels/workbook.xml.rels":rels(["a","worksheet","worksheets/sheet1.xml"],["b","styles","styles.xml"],["c","worksheet","worksheets/sheet2.xml"]),
    "xl/styles.xml":`<styleSheet xmlns="${main}">${font}<cellStyleXfs count="1">${xf}/></cellStyleXfs><cellXfs count="3">${xf} xfId="0"/>${xf} xfId="0" applyProtection="1"><protection hidden="1"/></xf>${xf} xfId="0" applyProtection="1"><protection locked="0"/></xf></cellXfs></styleSheet>`,
    "xl/worksheets/sheet1.xml":`<worksheet xmlns="${main}"><sheetData><row r="1"><c r="A1" s="2"><v>2</v></c><c r="B1" s="1"><f>A1*3</f><v>6</v></c></row></sheetData><sheetProtection sheet="1"/></worksheet>`,
    // The editor changes nothing on a protected sheet, not even an unlocked cell. So the edit is made here.
    "xl/worksheets/sheet2.xml":`<worksheet xmlns="${main}"><sheetData><row r="1"><c r="A1"><v>2</v></c></row></sheetData></worksheet>`,
  },true)).toString("base64");
  const result=await page.evaluate(async data=>{
    const {nativeSource,read,exportNative,unzip}=await import("/live-files.mjs");
    // If the editor refuses, say at which request and with which code. Nothing of the workbook is in there.
    const replies:number[][]=[], Plain=globalThis.Worker;
    globalThis.Worker=class extends Plain {
      constructor(...args:ConstructorParameters<typeof Plain>) {
        super(...args);
        this.addEventListener("message",({data})=>{ if(data.header instanceof ArrayBuffer) replies.push([...new Uint8Array(data.header).slice(34,36)]); });
      }
    };
    const original=Uint8Array.from(atob(data),c=>c.charCodeAt(0)), {headers}=await nativeSource(original,"xlsx");
    const {nodes}=await read(original,"xlsx"), cells=nodes[0].attrs, shown=cells["c:0:1"];
    const view={app:"jadawel",list:()=>nodes.map(({ref,attrs,...n}:any)=>({...n,id:ref,attrs:{...attrs,ref}}))};
    const save=()=>exportNative(view,"xlsx",{profile:"preserve",source:async()=>new Response(original,{headers})});
    nodes[1].attrs["c:0:0"]="5";
    const saved=await save().catch(error=>{ throw Error(error.message+", replies "+JSON.stringify(replies)); });
    const zip=unzip(saved), sheet=await zip.text("xl/worksheets/sheet1.xml"), open=await zip.text("xl/worksheets/sheet2.xml");
    // Whoever gets that file is as little told of the formula as with the first one.
    const again=await read(saved,"xlsx"), told=again.nodes[0].attrs["c:0:1"].startsWith("=");
    // The shared document cannot say that a formula is here, so a save must not replace it.
    cells["c:0:1"]="9";
    const refused=await save().then(()=>"saved",error=>error.message);
    return {shown,kept:/<f[^>]*>A1\*3<\/f>/.test(sheet),edited:/<c r="A1"[^>]*><v>5<\/v>/.test(open),
      guarded:/<sheetProtection[^>]* sheet="1"/.test(sheet),told,refused};
  },original);
  assert.deepEqual(result,{shown:"6",kept:true,edited:true,guarded:true,told:false,refused:"loss"});
});

test("chromium live native exports reopen in each pinned worker after an edit",async t=>{
  const {origin}=await serve(t), browser=await chromium.launch();
  t.after(()=>browser.close());
  const {page}=await open(browser,origin);
  // This release deliberately disables cloud sharing. Serve only the two local export modules.
  await page.route(/\/live-(files|engine)\.mjs$/,route=>route.fulfill({
    contentType:"text/javascript",body:readFileSync("crates/maktab-web/js/"+new URL(route.request().url()).pathname.slice(1))
  }));
  for(const [app,ext] of Object.entries({nosos:"docx",jadawel:"xlsx",shara2e7:"pptx",rosoom:"vsdx",wathaeq:"pdf"})) {
    const pdf=app==="wathaeq"?readFileSync(new URL("./fixtures/desktop/agreement-en.pdf",import.meta.url)).toString("base64"):"";
    const result=await page.evaluate(async({app,ext,pdf})=>{
      const {blank,nativeSource,read,exportNative}=await import("/live-files.mjs");
      const source=pdf?Uint8Array.from(atob(pdf),c=>c.charCodeAt(0)):null;
      const doc=source?await read(source,ext):blank(app);
      if(app==="nosos") doc.nodes[0].text="old";
      if(app==="jadawel") doc.nodes[0].attrs["c:0:0"]="42";
      if(app==="shara2e7" || app==="rosoom") doc.nodes.push({kind:app==="rosoom"?"node":"shape",ref:"item",
        parent:doc.nodes[0].ref,attrs:{at:"50,50",size:"180,80",shape:"rect"},text:"old"});
      const view=(items:any[])=>({app,list:()=>items.map(({ref,attrs,...n})=>({...n,id:ref,attrs:{...attrs,ref}}))});
      if(source) {
        try { await exportNative(view(doc.nodes),ext,{profile:"clean-copy"}); return false; }
        catch(error) { if((error as Error).message!=="unsupported") throw error; }
      }
      const original=source??await exportNative(view(doc.nodes),ext,{profile:"clean-copy"});
      const {headers}=await nativeSource(original,ext);
      const options={profile:"preserve-source",source:async()=>new Response(original,{headers})};
      const {nodes}=await read(original,ext), current=view(nodes);
      const same=await exportNative(current,ext,options);
      if(!same.every((b:number,i:number)=>b===original[i]) || same.length!==original.length) return false;
      if(app==="jadawel") nodes[0].attrs["c:0:0"]="=2+3";
      else if(app==="wathaeq") nodes.push({ref:"n",parent:"1",kind:"note",attrs:{at:"10,10"},text:"live agreement note"});
      else nodes.at(-1).text="new";
      const bytes=await exportNative(current,ext,options);
      const copy=await read(bytes,ext);
      if(app==="wathaeq") {
        // An incremental save retains the complete agreement, including every page stream.
        if(bytes.length<=original.length || !original.every((b:number,i:number)=>b===bytes[i])) return false;
        const {engine}=await import("/live-engine.mjs");
        const xfdf=await engine(app,ext,bytes,(worker:any)=>worker.export("xfdf"));
        return new TextDecoder().decode(xfdf).includes("live agreement note");
      }
      return app==="jadawel"?copy.nodes[0].attrs["c:0:0"]==="=2+3":copy.nodes.at(-1).text==="new";
    },{app,ext,pdf});
    assert.equal(result,true,app);
  }
});
