import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test } from "node:test";
import { gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import { evaluateLauncherBudget, stagedLauncher, type TransferAsset } from "./measure-transfer.ts";

const dir = "workers/edge-gateway/public";
const mixed = "تَقْرِير Q4 ٢٠٢٦.docx";
const sentinel = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
const original = Buffer.from("PK\x03\x04" + sentinel);
const textFile = (name: string, text: string) => ({ name, mimeType: "text/plain", buffer: Buffer.from(text) });

async function download(page: Page, selector: string) {
  const [result] = await Promise.all([page.waitForEvent("download"), page.locator(selector).click()]);
  assert.equal(await result.failure(), null);
  return readFileSync(await result.path());
}

// Only the transport is local. The worker validates the canonical request and
// chooses the ASSETS path, status, MIME type and security policy for every body.
for (const engine of [chromium, firefox, webkit]) {
  test(engine.name() + " anonymous local editing via the staged edge gateway", async t => {
    const allowed = new Map(stagedLauncher(dir).map(asset => [asset.path, asset]));
    const transfers: TransferAsset[] = [];
    const server = createServer(async (req, res) => {
      const response = await handleRequest(new Request("https://" + CANONICAL_HOST + req.url, { method: req.method }), {
        ASSETS: { async fetch(request) {
          const path = new URL(request.url).pathname;
          const raw = readFileSync(join(dir, path));
          if (path.endsWith(".woff2")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        } },
      });
      const body = Buffer.from(await response.arrayBuffer());
      const path = req.url!;
      if (path !== "/favicon.ico") {
        transfers.push({ path, encodedBytes: body.length, kind: allowed.get(path)?.kind ?? "engine" });
      }
      res.writeHead(response.status, Object.fromEntries(response.headers));
      res.end(body);
    });
    server.listen(0, "127.0.0.1");
    t.after(() => server.close());
    await once(server, "listening");
    const address = server.address();
    assert.ok(address && typeof address !== "string");
    const origin = "http://127.0.0.1:" + address.port;
    const browser = await engine.launch();
    t.after(() => browser.close());
    const context = await browser.newContext({ locale: "en-US", viewport: { width: 1440, height: 1100 } });
    const page = await context.newPage();
    const errors: string[] = [];
    const log: string[] = [];
    const external: string[] = [];
    page.on("console", msg => log.push(msg.text()));
    page.on("pageerror", err => errors.push(err.message));
    page.on("request", request => {
      if (new URL(request.url()).origin !== origin) external.push(request.url());
    });
    await page.addInitScript(() => {
      // Exercise the real FileList / Blob paths even on secure Chromium.
      for (const name of ["showOpenFilePicker", "showSaveFilePicker"]) {
        Object.defineProperty(window, name, { configurable: true, writable: true, value: undefined });
      }
      const audit = { reads: [] as string[], urls: [] as string[], revoked: [] as string[], picks: 0 };
      Object.assign(window, { audit });
      const read = File.prototype.arrayBuffer;
      File.prototype.arrayBuffer = function () { audit.reads.push(this.name); return read.call(this); };
      const create = URL.createObjectURL.bind(URL);
      const revoke = URL.revokeObjectURL.bind(URL);
      URL.createObjectURL = blob => {
        const url = create(blob);
        audit.urls.push(url);
        return url;
      };
      URL.revokeObjectURL = url => { audit.revoked.push(url); revoke(url); };
      document.addEventListener("click", event => {
        if ((event.target as Element).id === "fileInput") audit.picks++;
      });
    });
    await page.goto(origin);
    await page.locator("#btnOpenMain").waitFor();
    await page.evaluate(() => document.fonts.ready.then(() => true));
    assert.deepEqual(errors, []);
    assert.deepEqual(await context.cookies(), []);
    const cold = evaluateLauncherBudget(transfers);
    assert.ok(cold.ok, cold.violations.join(", "));
    assert.deepEqual(external, []);
    for (const suffix of ["/", ".js", ".css", ".wasm", ".woff2", "manifest.json"]) {
      assert.ok(transfers.some(x => x.path.endsWith(suffix)), suffix);
    }
    assert.ok(await page.locator("#btnSaveTop").isDisabled());
    for (const role of ["banner", "main", "toolbar", "complementary", "status"] as const) {
      assert.ok(await page.getByRole(role, { name: /.+/ }).first().isVisible(), role);
    }
    await page.keyboard.press("Tab");
    assert.ok(await page.locator(".skip-link:focus-visible").isVisible());
    assert.notEqual(await page.locator(".skip-link").evaluate(el => getComputedStyle(el).outlineStyle), "none");
    await page.locator("#fileInput").setInputFiles([
      { name: mixed, mimeType: "application/octet-stream", buffer: original },
      textFile("SECRET_991.txt", "draft"), textFile("third.txt", "third"),
    ]);
    await page.locator("#queuedFiles").waitFor();
    await page.locator("#editorSurface").waitFor();
    const editor = page.locator("#editorSurface");
    assert.equal(await editor.evaluate(el => el.readOnly), true);
    assert.deepEqual(await page.evaluate(() => window.audit.reads), [mixed]);
    for (const lang of ["ar", "en"]) {
      await page.locator('[data-lang="' + lang + '"]').click();
      const dir = lang === "ar" ? "rtl" : "ltr";
      await page.locator('html[lang="' + lang + '"][dir="' + dir + '"]').waitFor();
      for (const zoom of [1, 2]) {
        await page.evaluate(z => { document.documentElement.style.zoom = String(z); }, zoom);
        assert.equal((await page.locator("#docFilename bdi").innerText()).trim(), mixed);
        const buttons = await page.getByRole("toolbar").locator("button").evaluateAll(nodes =>
          nodes.map(node => ({ id: node.id, x: node.getBoundingClientRect().x })));
        assert.deepEqual(buttons.map(b => b.id), ["btnOpenTop", "btnSaveTop", "btnKeepTop"]);
        const sign = lang === "ar" ? -1 : 1;
        assert.ok(buttons.slice(1).every((b, i) => sign * (b.x - buttons[i].x) > 0));
      }
      await page.evaluate(() => { document.documentElement.style.zoom = "1"; });
    }
    await page.evaluate(() => document.fonts.ready.then(() => true));
    assert.deepEqual(await download(page, "#btnSaveTop"), original);
    assert.deepEqual(await download(page, "#retryDownload"), original);
    const urls = await page.evaluate(() => window.audit);
    assert.equal(urls.urls.length, 2);
    assert.equal(urls.revoked.length, 0);
    await page.locator("#nextFile").click();
    await page.waitForFunction(() => document.querySelector("#editorSurface").value === "draft");
    assert.deepEqual(await page.evaluate(() => window.audit.revoked), urls.urls);
    assert.deepEqual(await page.evaluate(() => window.audit.reads), [mixed, "SECRET_991.txt"]);
    await editor.focus();
    await editor.evaluate(el => {
      el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      el.value = "تَقْرِير";
      el.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
      for (const key of ["Enter", "o", "s"]) {
        el.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: key !== "Enter", bubbles: true }));
      }
    });
    assert.ok(await page.locator("#btnSaveDoc").isDisabled());
    await page.locator("#btnCloseDoc").dispatchEvent("click");
    assert.equal(await page.getByRole("alertdialog").count(), 0);
    assert.equal(await page.evaluate(() => window.audit.picks), 0);
    assert.equal(await page.evaluate(() => window.audit.urls.length), 2);
    await editor.evaluate(el => {
      el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: el.value }));
    });
    await page.locator("#modeChip.dirty").waitFor();
    await editor.dispatchEvent("input");
    for (const lang of ["ar", "en"]) {
      await page.locator('[data-lang="' + lang + '"]').click();
      await page.waitForFunction(l => document.documentElement.lang === l, lang);
      assert.equal(await editor.inputValue(), "تَقْرِير");
    }
    assert.deepEqual(await download(page, "#btnSaveDoc"), Buffer.from("تَقْرِير"));
    assert.match(await page.locator("footer[aria-live]").innerText(), /Download offered/);
    const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
    for (const trigger of ["#btnCloseDoc", ".brand"]) {
      await page.locator(trigger).click();
      await dialog.locator("button:focus").waitFor();
      assert.equal(await dialog.locator("button:focus").innerText(), "Stay on current file");
      await page.keyboard.press("Enter");
      await page.locator(trigger + ":focus").waitFor();
      assert.equal(await editor.inputValue(), "تَقْرِير");
    }
    await page.locator("#nextFile").click();
    await dialog.getByText("Stay on current file").click();
    assert.equal(await editor.inputValue(), "تَقْرِير");
    await page.locator("#btnCloseDoc").click();
    await dialog.getByText("Discard edits").click();
    await page.locator("#dropzone").waitFor();
    await page.getByRole("button", { name: "third.txt" }).click();
    await page.waitForFunction(() => document.querySelector("#editorSurface").value === "third");
    await page.locator("#btnCloseDoc").click();
    await page.locator("#dropzone").evaluate((el, text) => {
      const transfer = new DataTransfer();
      transfer.items.add(new File([text], "CONFIDENTIAL.txt", { type: "text/plain" }));
      el.dispatchEvent(new DragEvent("drop", { dataTransfer: transfer, bubbles: true, cancelable: true }));
    }, sentinel);
    await editor.waitFor();
    assert.equal(await editor.inputValue(), sentinel);
    assert.deepEqual(await download(page, "#btnSaveTop"), Buffer.from(sentinel));
    await page.locator("#btnCloseDoc").click();
    await page.locator("#fileInput").setInputFiles([textFile("spoof.pdf", "invalid")]);
    await page.getByText("Unsupported or oversized file").first().waitFor();
    assert.ok(!(await page.evaluate(() => window.audit.reads)).includes("spoof.pdf"));
    // Prove both per-engine and aggregate admission with a small real prefix.
    await page.locator("#dropzone").evaluate(el => {
      const transfer = new DataTransfer();
      const size = Object.getOwnPropertyDescriptor(Blob.prototype, "size").get;
      Object.defineProperty(File.prototype, "size", { get() {
        if (this.name === "large.txt") return 33 << 20;
        if (this.name === "full.pdf") return 64 << 20;
        return size.call(this);
      } });
      for (const name of ["small.txt", "large.txt", "full.pdf"]) {
        transfer.items.add(new File([name.endsWith(".pdf") ? "%PDF-1" : "x"], name));
      }
      el.dispatchEvent(new DragEvent("drop", { dataTransfer: transfer, bubbles: true, cancelable: true }));
    });
    await editor.waitFor();
    assert.equal(await page.locator("#queuedFiles").count(), 0);
    assert.equal(await editor.inputValue(), "x");
    await page.locator("#btnCloseDoc").click();
    if (engine === chromium) await exerciseHandles(page);
    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assert.match(log.join("\n"), /shell\.mount/);
    assert.match(log.join("\n"), /file\.pick/);
    assert.doesNotMatch(log.join("\n"), /SECRET_991|CONFIDENTIAL|TOP_SECRET_DOCUMENT_BODY|VAULT_KEY_XYZ|تَقْرِير/);
    assert.ok(evaluateLauncherBudget(transfers).ok);
  });
}

async function exerciseHandles(page: Page) {
  // Simulate picker results, keeping all permission, identity and stream logic in WASM.
  await page.evaluate(() => {
    const state = { calls: [] as string[], data: "alpha", race: false, failure: "", reads: 0 };
    const handle = {
      async getFile() {
        state.reads++;
        const data = state.race && state.reads === 3 ? "ALPHA" : state.data;
        return new File([data], "local.txt", { lastModified: 1 });
      },
      async isSameEntry(other) { return other === handle; },
      async queryPermission(options) { state.calls.push("query:" + options.mode); return "prompt"; },
      async requestPermission(options) { state.calls.push("request:" + options.mode); return "granted"; },
      async createWritable() {
        state.calls.push("create");
        let pending = "";
        return {
          async write(bytes) {
            state.calls.push("write");
            if (state.failure === "write") throw Error("write");
            pending = new TextDecoder().decode(bytes);
          },
          async close() {
            state.calls.push("close");
            if (state.failure === "close") throw Error("close");
            state.data = pending;
          },
          async abort() { state.calls.push("abort"); },
        };
      },
    };
    Object.assign(window, { state, handle, showOpenFilePicker: async () => [handle] });
  });
  await page.locator("#btnOpenTop").click();
  const editor = page.locator("#editorSurface");
  await editor.waitFor();
  assert.deepEqual(await download(page, "#btnSaveTop"), Buffer.from("alpha"));
  await editor.fill("beta");
  await page.evaluate(() => {
    window.showOpenFilePicker = undefined;
    window.showSaveFilePicker = async () => window.handle;
    window.state.race = true;
  });
  await page.locator("#btnSaveTop").click();
  await page.getByText(/Original changed on disk/).first().waitFor();
  assert.ok(!(await page.evaluate(() => window.state.calls)).includes("create"));
  for (const failure of ["write", "close", ""]) {
    await page.evaluate(fail => {
      window.state.calls = [];
      window.state.race = false;
      window.state.failure = fail;
    }, failure);
    await page.locator("#btnSaveDoc").click();
    await page.waitForFunction(fail => fail ? window.state.calls.includes("abort") : window.state.data === "beta", failure);
    const calls = await page.evaluate(() => window.state.calls);
    const sequence = ["query:readwrite", "request:readwrite"];
    assert.deepEqual(calls, [...sequence, ...sequence, "create", "write",
      ...(failure === "write" ? [] : ["close"]), ...(failure ? ["abort"] : [])]);
    assert.equal(await page.locator("#modeChip.dirty").count(), failure ? 1 : 0);
  }
}
