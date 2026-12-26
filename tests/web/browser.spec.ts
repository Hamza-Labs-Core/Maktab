import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test } from "node:test";
import { gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import { auditIcons } from "./icons.ts";
import { watchLifecycle } from "./lifecycle.ts";
import { evaluateLauncherBudget, stagedLauncher, type TransferAsset } from "./measure-transfer.ts";

const dir = "workers/edge-gateway/public";
const mixed = "تَقْرِير Q4 ٢٠٢٦.docx";
const sentinel = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";
const original = Buffer.from("PK\x03\x04" + sentinel);
const textFile = (name: string, text: string) => ({ name, mimeType: "text/plain", buffer: Buffer.from(text) });

// Page errors and console lines per page, so a stuck wait can say what the app did.
const traces = new WeakMap<Page, { errors: string[]; log: string[] }>();

// The language switch is one icon button that toggles to the other language.
async function setLang(page: Page, lang: string) {
  if (await page.evaluate(() => document.documentElement.lang) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  try {
    await page.waitForFunction(l => document.documentElement.lang === l, lang, { timeout: 20_000 });
  } catch (err) {
    // Also tell a stalled app from stalled animation frames, which waitForFunction polls on.
    const state = await page.evaluate(async () => ({
      lang: document.documentElement.lang,
      toggle: document.querySelector("#langToggle")?.getAttribute("data-lang"),
      active: document.activeElement?.id,
      visibility: document.visibilityState,
      frame: await new Promise(done => {
        requestAnimationFrame(() => done("fired"));
        setTimeout(() => done("no frame within 1s"), 1000);
      }),
    })).catch(e => String(e));
    const trace = traces.get(page);
    throw new Error("language did not switch to " + lang + ": " + JSON.stringify({
      state, errors: trace?.errors, log: trace?.log.slice(-15),
    }), { cause: err });
  }
}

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
    const context = await browser.newContext({
      locale: "en-US", viewport: { width: 1440, height: 1100 }, reducedMotion: "reduce", acceptDownloads: true,
    });
    const page = await context.newPage();
    const errors: string[] = [];
    const log: string[] = [];
    const external: string[] = [];
    page.on("console", msg => log.push(msg.text()));
    page.on("pageerror", err => errors.push(err.message));
    traces.set(page, { errors, log });
    watchLifecycle(page, engine.name() + " browser.spec");
    page.on("request", request => {
      // A file could leave only in a request to another origin or in one that sends a body.
      if (new URL(request.url()).origin !== origin || request.method() !== "GET") external.push(request.url());
    });
    await page.addInitScript(() => {
      // Exercise the real FileList / Blob paths even on secure Chromium.
      for (const name of ["showOpenFilePicker", "showSaveFilePicker"]) {
        Object.defineProperty(window, name, { configurable: true, writable: true, value: undefined });
      }
      const audit = { reads: [] as string[], urls: [] as string[], revoked: [] as string[], picks: 0, savePicks: 0, streams: 0 };
      Object.assign(window, { audit });
      // A picker is available and could select the externally modified original.
      window.showSaveFilePicker = async () => {
        audit.savePicks++;
        return {
          async queryPermission() { return "granted"; },
          async getFile() { return new File(["changed"], "original.txt"); },
          async createWritable() { audit.streams++; throw Error("unexpected stream"); },
        };
      };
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
    // The tab icon loads as an image under the page's own security policy.
    assert.ok(await page.evaluate(async () => {
      const icon = new Image();
      icon.src = document.querySelector<HTMLLinkElement>('link[rel="icon"]')!.href;
      await icon.decode();
      return icon.naturalWidth > 0;
    }));
    assert.ok(await page.locator("#btnSaveTop").isDisabled());
    for (const role of ["banner", "main", "toolbar", "complementary", "status"] as const) {
      assert.ok(await page.getByRole(role, { name: /.+/ }).first().isVisible(), role);
    }
    await page.keyboard.press("Tab");
    await page.locator(".skip-link:focus-visible").waitFor();
    assert.notEqual(await page.locator(".skip-link").evaluate(el => getComputedStyle(el).outlineStyle), "none");
    for (const lang of ["ar", "en"]) {
      await setLang(page, lang);
      const icons = (await auditIcons(page, lang)).map(item => item.id);
      for (const [id, label] of [["themeToggle", lang === "ar" ? "المظهر" : "Appearance"],
        ["langToggle", lang === "ar" ? "English" : "العربية"]]) {
        const control = page.locator("#" + id);
        assert.equal((await control.textContent())?.trim(), label);
        assert.ok((await control.getAttribute("aria-label"))?.includes(label));
      }
      for (const id of ["btnSaveTop", "btnKeepTop", "stateNoSignIn", "stateNotUploaded", "nosos"]) {
        assert.ok(icons.includes(id), id + " should be an icon with a tooltip");
      }
      const note = JSON.parse(readFileSync(new URL("../../crates/maktab-web/locales/" + lang + ".json", import.meta.url), "utf8")).previewNote;
      assert.ok(await page.getByText(note, { exact: true }).isVisible());
      assert.equal(await page.locator('[data-app="sign"]').count(), 0);
      // Hover shows the tooltip, with the shortcut.
      await page.locator("#btnKeepTop").hover();
      await page.locator("#tip-keep-top.open").waitFor();
      assert.match(await page.locator("#tip-keep-top").textContent() ?? "", /Ctrl\+E/);
      await page.mouse.move(1, 1000);
      await page.locator("#tip-keep-top:not(.open)").waitFor({ state: "attached" });
      // Keyboard focus shows it too, and Escape dismisses it.
      await page.locator("#btnOpenTop").focus();
      await page.keyboard.press("Tab");
      await page.locator("#btnKeepTop:focus").waitFor();
      await page.locator("#tip-keep-top.open").waitFor({ state: "visible" });
      await page.keyboard.press("Escape");
      await page.locator("#tip-keep-top:not(.open)").waitFor({ state: "attached" });
    }
    await page.locator("#fileInput").setInputFiles([
      { name: mixed, mimeType: "application/octet-stream", buffer: original },
      textFile("SECRET_991.txt", "draft"), textFile("third.txt", "third"), textFile("fourth.txt", "fourth"),
    ]);
    await page.locator("#queuedFiles").waitFor();
    await page.locator("#editorSurface").waitFor();
    const editor = page.locator("#editorSurface");
    assert.equal(await editor.evaluate(el => el.readOnly), true);
    assert.deepEqual(await page.evaluate(() => window.audit.reads), [mixed]);
    for (const lang of ["ar", "en"]) {
      await setLang(page, lang);
      const icons = (await auditIcons(page, lang)).map(item => item.id);
      for (const id of ["btnSaveTop", "btnCloseDoc", "modeChip", "nextFile", "queueState"]) {
        assert.ok(icons.includes(id), id + " should be an icon with a tooltip");
      }
      // The state is a picture, not words, and Save has something to save now.
      assert.equal(await page.locator("#modeChip > svg:only-child").count(), 1);
      assert.equal(await page.locator("#modeChip").textContent(), "");
      assert.ok(await page.locator("#btnSaveTop").isEnabled());
      const dir = lang === "ar" ? "rtl" : "ltr";
      await page.locator('html[lang="' + lang + '"][dir="' + dir + '"]').waitFor();
      for (const zoom of [1, 2]) {
        await page.evaluate(z => { document.documentElement.style.zoom = String(z); }, zoom);
        assert.equal((await page.locator("#docFilename bdi").innerText()).trim(), mixed);
        const buttons = await page.getByRole("toolbar").locator("button:visible").evaluateAll(nodes =>
          nodes.map(node => ({ id: node.id, x: node.getBoundingClientRect().x })));
        assert.deepEqual(buttons.map(b => b.id), ["btnOpenTop", "btnSaveTop"]);
        assert.equal(await page.locator("#btnKeepTop").isVisible(), false);
        const sign = lang === "ar" ? -1 : 1;
        assert.ok(buttons.slice(1).every((b, i) => sign * (b.x - buttons[i].x) > 0));
      }
      await page.evaluate(() => { document.documentElement.style.zoom = "1"; });
    }
    await page.evaluate(() => document.fonts.ready.then(() => true));
    assert.deepEqual(await download(page, "#btnSaveTop"), original);
    assert.deepEqual(await download(page, "#retryDownload"), original);
    const urls = await page.evaluate(() => window.audit);
    assert.equal(urls.savePicks, 0);
    assert.equal(urls.streams, 0);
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
    await page.locator("#btnSaveTop:disabled").waitFor();
    // Ctrl+S cannot save half a word, and says so.
    await page.locator("#statusFile").getByText("Finish the word you are typing first, then save.", { exact: true }).waitFor();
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
      await setLang(page, lang);
      assert.equal(await editor.inputValue(), "تَقْرِير");
    }
    assert.deepEqual(await download(page, "#btnSaveTop"), Buffer.from("تَقْرِير"));
    await page.locator("#statusFile").getByText("Download offered", { exact: true }).waitFor();
    const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
    for (const trigger of ["#btnCloseDoc", ".brand"]) {
      await page.locator(trigger).click();
      await dialog.locator("button:focus").waitFor();
      assert.equal(await dialog.locator("button:focus").getAttribute("aria-label"), "Stay on current file");
      await page.keyboard.press("Enter");
      await page.locator(trigger + ":focus").waitFor();
      assert.equal(await editor.inputValue(), "تَقْرِير");
    }
    await page.locator("#nextFile").click();
    await dialog.getByRole("button", { name: "Stay on current file", exact: true }).click();
    await page.locator("#nextFile:focus").waitFor();
    assert.equal(await editor.inputValue(), "تَقْرِير");
    const queued = page.getByRole("button", { name: "third.txt", exact: true });
    await queued.click();
    await dialog.getByText("Open queued file", { exact: true }).click();
    await queued.waitFor({ state: "detached" });
    await page.locator("#editorSurface:focus").waitFor();
    assert.equal(await editor.inputValue(), "third");
    const chipShape = () => page.locator("#modeChip").evaluate(el => getComputedStyle(el).borderRadius);
    if (engine.name() === "chromium") await page.emulateMedia({ forcedColors: "active" });
    const warnsOnLeave = () => page.evaluate(() => !window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
    assert.equal(await warnsOnLeave(), false);
    const cleanShape = await chipShape();
    await editor.fill("discard this draft");
    await page.locator("#modeChip.dirty").waitFor();
    assert.notEqual(await chipShape(), cleanShape);
    assert.equal(await warnsOnLeave(), true);
    if (engine.name() === "chromium") await page.emulateMedia({ forcedColors: "none" });
    await page.locator("#btnCloseDoc").click();
    await dialog.getByText("Discard edits").click();
    await page.locator("#dropzone").waitFor();
    await page.locator("#btnOpenTop:focus").waitFor();
    // Discarding the active document must leave other queued files available.
    await page.getByRole("button", { name: "fourth.txt", exact: true }).click();
    await page.locator("#editorSurface:focus").waitFor();
    assert.equal(await editor.inputValue(), "fourth");
    await page.locator("#btnCloseDoc").click();
    await page.locator("#btnOpenTop:focus").waitFor();
    for (const app of ["wathaeq", "shara2e7"]) {
      await page.locator('[data-app="' + app + '"]').click();
      if (app === "shara2e7") {
        await page.locator('#shara2e7Toolbar[role="toolbar"]').waitFor();
        assert.equal(await editor.isVisible(), false);
      } else {
        await editor.waitFor();
      }
      await page.locator("#btnSaveTop:disabled").waitFor();
      await page.locator("#btnCloseDoc").click();
      await page.locator("#btnOpenTop:focus").waitFor();
    }
    const crlf = "one\r\ntwo\r\n";
    await page.locator("#fileInput").setInputFiles(textFile("lines.txt", crlf));
    await page.locator("#editorSurface:focus").waitFor();
    assert.equal(await editor.inputValue(), "one\ntwo\n");
    await editor.evaluate(el => {
      const baseline = el.value;
      el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      el.value += "preedit";
      el.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
      el.value = baseline;
      el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "" }));
      el.dispatchEvent(new InputEvent("input", { bubbles: true }));
    });
    assert.deepEqual(await download(page, "#btnSaveTop"), Buffer.from(crlf));
    assert.equal(await page.locator("#modeChip.dirty").count(), 0);
    await page.locator("#btnCloseDoc").click();
    await page.locator("#btnOpenTop:focus").waitFor();
    await page.locator("#dropzone").evaluate((el, text) => {
      const transfer = new DataTransfer();
      transfer.items.add(new File([text], "CONFIDENTIAL.txt", { type: "text/plain" }));
      el.dispatchEvent(new DragEvent("drop", { dataTransfer: transfer, bubbles: true, cancelable: true }));
    }, sentinel);
    await page.locator("#editorSurface:focus").waitFor();
    assert.equal(await editor.inputValue(), sentinel);
    assert.deepEqual(await download(page, "#btnSaveTop"), Buffer.from(sentinel));
    assert.deepEqual(await page.evaluate(() => [window.audit.savePicks, window.audit.streams]), [0, 0]);
    await page.locator("#btnCloseDoc").click();
    await page.locator("#btnOpenTop:focus").waitFor();
    await page.locator("#fileInput").setInputFiles([textFile("spoof.pdf", "invalid")]);
    await page.locator("#statusFile").getByText("Unsupported or oversized file: \u2068spoof.pdf\u2069", { exact: true }).waitFor();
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
    await page.locator("#editorSurface:focus").waitFor();
    assert.equal(await page.locator("#queuedFiles").count(), 0);
    assert.equal(await editor.inputValue(), "x");
    await page.locator("#toast.show").getByText("Unsupported or oversized file: \u2068large.txt\u2069 · \u2068full.pdf\u2069", { exact: true }).waitFor();
    await page.locator("#btnCloseDoc").click();
    await page.locator("#btnOpenTop:focus").waitFor();
    await exerciseHandles(page, log);
    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assert.match(log.join("\n"), /shell\.mount/);
    assert.match(log.join("\n"), /file\.pick/);
    assert.doesNotMatch(log.join("\n"), /SECRET_991|CONFIDENTIAL|TOP_SECRET_DOCUMENT_BODY|VAULT_KEY_XYZ|تَقْرِير/);
    // Engine workers and font packs load lazily for documents. Only the launcher
    // assets count against the cold budget.
    assert.ok(evaluateLauncherBudget(transfers.filter(x => allowed.has(x.path))).ok);
  });
}

async function exerciseHandles(page: Page, log: string[]) {
  // Simulate picker results, keeping all permission, identity and stream logic in WASM.
  await page.evaluate(() => {
    const state = { calls: [] as string[], data: "alpha", race: false, failure: "", reads: 0 };
    const handle = {
      async getFile() {
        state.reads++;
        const data = state.race && state.reads === 3 ? "ALPHA" : state.data;
        return new File([data], "local.txt", { lastModified: 1 });
      },
      async isSameEntry(other) { state.calls.push("identity"); return other === handle; },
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
    const makeUnreadableHandle = (name: string) => ({
      async getFile() {
        const file = new File(["ok"], name, { lastModified: 1 });
        file.arrayBuffer = () => Promise.reject(new DOMException("unreadable", "NotReadableError"));
        return file;
      },
    });
    const brokenActive = makeUnreadableHandle("broken-active.txt");
    const brokenEmpty = makeUnreadableHandle("broken-empty.txt");
    Object.assign(window, {
      state,
      handle,
      showOpenFilePicker: async () => [handle, brokenActive, brokenEmpty],
      showSaveFilePicker: undefined,
    });
  });
  await page.locator("#btnOpenTop").click();
  const editor = page.locator("#editorSurface");
  await page.locator("#editorSurface:focus").waitFor();
  // Activating an unreadable queued file removes its button and restores focus to the active editor.
  const brokenActiveBtn = page.getByRole("button", { name: "broken-active.txt", exact: true });
  await brokenActiveBtn.click();
  await brokenActiveBtn.waitFor({ state: "detached" });
  await page.locator("#statusFile").getByText("Could not be read. If the file was changed or moved, choose it again: \u2068broken-active.txt\u2069", { exact: true }).waitFor();
  await page.locator("#editorSurface:focus").waitFor();
  assert.equal(await editor.inputValue(), "alpha");
  // Closing to the empty launcher and activating another unreadable queued file focuses Open file.
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
  const brokenEmptyBtn = page.getByRole("button", { name: "broken-empty.txt", exact: true });
  await brokenEmptyBtn.click();
  await brokenEmptyBtn.waitFor({ state: "detached" });
  await page.locator("#statusFile").getByText("Could not be read. If the file was changed or moved, choose it again: \u2068broken-empty.txt\u2069", { exact: true }).waitFor();
  await page.locator("#btnOpenTop:focus").waitFor();
  // Reopen the healthy handle (resetting read count) to exercise FSA save/overwrite/error flows.
  await page.evaluate(() => {
    window.state.reads = 0;
    window.showOpenFilePicker = async () => [window.handle];
  });
  await page.locator("#btnOpenTop").click();
  await page.locator("#editorSurface:focus").waitFor();
  assert.deepEqual(await download(page, "#btnSaveTop"), Buffer.from("alpha"));
  await editor.fill("beta");
  await page.locator("#modeChip.dirty").waitFor();
  await exercisePickerErrors(page, log);
  await page.evaluate(() => {
    window.showOpenFilePicker = undefined;
    window.showSaveFilePicker = async () => window.handle;
    window.state.race = true;
  });
  await page.locator("#btnSaveTop").click();
  await page.locator("#statusFile").getByText(/Original changed on disk/).waitFor();
  assert.ok(!(await page.evaluate(() => window.state.calls)).includes("create"));
  for (const failure of ["write", "close", ""]) {
    await page.evaluate(fail => {
      window.state.calls = [];
      window.state.race = false;
      window.state.failure = fail;
    }, failure);
    await page.locator("#btnSaveTop").click();
    await page.waitForFunction(fail => fail ? window.state.calls.includes("abort") : window.state.data === "beta", failure);
    await page.locator("#btnSaveTop:enabled").waitFor();
    await page.locator(failure ? "#modeChip.dirty" : "#modeChip:not(.dirty)").waitFor();
    const calls = await page.evaluate(() => window.state.calls);
    const sequence = ["query:readwrite", "request:readwrite"];
    assert.deepEqual(calls, [...sequence, "identity", ...sequence, "create", "write",
      ...(failure === "write" ? [] : ["close"]), ...(failure ? ["abort"] : [])]);
    assert.equal(await page.locator("#modeChip.dirty").count(), failure ? 1 : 0);
  }
  // Ctrl+S while a save is on its way starts no second one, and says so.
  await editor.fill("gamma");
  await page.locator("#modeChip.dirty").waitFor();
  await page.evaluate(() => {
    window.state.calls = [];
    window.showSaveFilePicker = () => new Promise(done => { window.letGo = () => done(window.handle); });
  });
  await page.locator("#btnSaveTop").click();
  await page.waitForFunction(() => window.letGo);
  await page.keyboard.press("Control+s");
  await page.locator("#toast.show").getByText("A file is still being opened or saved. Try again in a moment.", { exact: true }).waitFor();
  await page.evaluate(() => window.letGo());
  await page.waitForFunction(() => window.state.data === "gamma");
  await page.locator("#modeChip:not(.dirty)").waitFor();
  await page.locator("#statusFile").getByText("Saved a local copy", { exact: true }).waitFor();
  assert.equal((await page.evaluate(() => window.state.calls)).filter(call => call === "write").length, 1);
}

async function exercisePickerErrors(page: Page, log: string[]) {
  const status = page.locator("#statusFile");
  const editor = page.locator("#editorSurface");
  for (const [method, button] of [["showOpenFilePicker", "#btnOpenTop"], ["showSaveFilePicker", "#btnSaveTop"]]) {
    for (const [name, code] of [["AbortError", ""], ["SecurityError", "permission"],
      ["NotAllowedError", "permission"], ["TypeError", "unsupported"], ["UnknownError", "conflict"]]) {
      // Reset the live status using the current session's last announcement.
      await setLang(page, "ar");
      await setLang(page, "en");
      await status.getByText("Download offered", { exact: true }).waitFor();
      const start = log.length;
      await page.evaluate(({ method, name, sentinel }) => {
        window.pickerCalled = false;
        window[method] = () => {
          window.pickerCalled = true;
          if (name === "TypeError") throw new TypeError(sentinel);
          return Promise.reject(new DOMException(sentinel, name));
        };
      }, { method, name, sentinel });
      const warning = code ? page.waitForEvent("console", msg =>
        msg.text().includes('"level":"WARN"') && msg.text().includes('"code":"' + code + '"')) : undefined;
      await Promise.all([page.locator(button).click(), warning]);
      assert.equal(await page.evaluate(() => window.pickerCalled), true);
      await page.locator("#btnSaveTop:enabled").waitFor();
      if (code) {
        const message = "File selection failed. Your current work is unchanged.";
        await page.locator('footer[aria-live="assertive"] #statusFile').getByText(message, { exact: true }).waitFor();
        assert.equal(await page.locator("#toast").textContent(), message);
      } else {
        assert.equal(await status.textContent(), "Download offered");
        assert.ok(!log.slice(start).some(line => line.includes('"level":"WARN"')));
      }
      assert.equal(await editor.inputValue(), "beta");
      assert.equal(await page.locator("#modeChip.dirty").count(), 1);
      assert.deepEqual(await page.evaluate(() => window.state.calls), []);
    }
  }
}
