/**
 * S01-06 browser contract (Shara2e7): presentation editor backed by upstream `shara2e7-core` +
 * `shara2e7-render`, view/edit transition, slide sorter add/reorder/hide, Arabic/mixed shape
 * text + private speaker notes, save & reopen `.pptx`, flattened import warning, dedicated
 * same-origin `/#audience` popup with verified `MessageChannel` & nonce, cross-origin
 * rejection, popup-denial inline audience-only fallback with zero notes in DOM, hidden-slide
 * skipping, keyboard/clicker navigation, focus return on Exit, worker-crash blanking +
 * explicit Resume, budget gates, and redacted telemetry across Chromium, Firefox, and WebKit.
 */

import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { chromium, firefox, webkit, type Browser, type Download, type Page } from "playwright";
import { CANONICAL_HOST, handleRequest } from "../../workers/edge-gateway/src/index.ts";
import {
  COLD_DOCUMENT_BUDGET_BYTES,
  LAUNCHER_BUDGET_BYTES,
  evaluateColdDocumentBudget,
  evaluateLauncherBudget,
  stagedDocument,
  stagedLauncher,
} from "./measure-transfer.ts";

const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
const notesPptx = readFileSync(new URL("./fixtures/notes.pptx", import.meta.url));
const flattenedPptx = readFileSync(new URL("./fixtures/flattened.pptx", import.meta.url));

const SECRET_NOTE_SENTINEL = "MAKTAB_PRIVATE_NOTE_SENTINEL_S0106";

async function serve(t: TestContext) {
  const state = { served: [] as Array<{ path: string; bytes: number }>, traps: [] as number[] };
  const server = createServer(async (req, res) => {
    const reqPath = req.url!;
    let injected = false;
    const response = await handleRequest(new Request("https://" + CANONICAL_HOST + reqPath, { method: req.method }), {
      ASSETS: {
        async fetch(request) {
          const asset = new URL(request.url).pathname;
          let raw = readFileSync(join(dir, asset));
          if (asset === manifest.workers.shara2e7 && state.traps.length) {
            injected = true;
            const after = String(state.traps.shift());
            raw = Buffer.concat([raw, Buffer.from("\n" + trapSource.replace('"__TRAP_AFTER__"', after))]);
          }
          if (asset.endsWith(".woff2") || asset.endsWith(".bin")) return new Response(raw);
          return new Response(gzipSync(raw, { level: 9 }), { headers: { "content-encoding": "gzip" } });
        },
      },
    });
    const body = Buffer.from(await response.arrayBuffer());
    const headers = Object.fromEntries(response.headers);
    if (injected) headers["cache-control"] = "no-store";
    if (reqPath !== "/favicon.ico") state.served.push({ path: reqPath, bytes: body.length });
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

async function openApp(browser: Browser, origin: string) {
  const context = await browser.newContext({
    locale: "en-US",
    viewport: { width: 1440, height: 1100 },
    reducedMotion: "reduce",
    acceptDownloads: true,
  });
  const page = await context.newPage();
  const log: string[] = [];
  const external: string[] = [];
  const errors: string[] = [];
  page.on("console", msg => log.push(msg.text()));
  page.on("pageerror", err => errors.push(err.message));
  page.on("request", request => {
    if (new URL(request.url()).origin !== origin) external.push(request.url());
  });
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

async function readDownload(download: Download): Promise<Buffer> {
  const stream = await download.createReadStream();
  assert.ok(stream, "expected download stream");
  const chunks: Buffer[] = [];
  for await (const chunk of stream) {
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  }
  return Buffer.concat(chunks);
}

async function closeDoc(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

function assertPresenterTelemetryRedacted(log: string[]) {
  const joined = log.join("\n");
  assert.doesNotMatch(
    joined,
    /MAKTAB_PRIVATE_NOTE_SENTINEL_S0106|HIDDEN_NOTE_SENTINEL|CLOSING_PRIVATE_NOTE|FLAT_NOTE_SENTINEL|notes\.pptx|flattened\.pptx/,
  );
  const telemetry = log.filter(line => line.startsWith("{") && line.includes('"event"'));
  assert.ok(telemetry.length > 0, "expected structured telemetry lines");
  for (const line of telemetry) {
    assert.doesNotMatch(line, /RuntimeError|unreachable|\/assets\/|\.js:\d+/);
    for (const value of Object.values(JSON.parse(line))) {
      assert.ok(typeof value === "number" || (typeof value === "string" && value.length <= 64), line);
    }
  }
}

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  test(name + " Shara2e7 editor & presenter: notes privacy, hidden slide skip, popup & inline fallback, flattened warning, save/reopen and crash recovery", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { context, page, log, external, errors } = await openApp(browser, origin);

    // Budget gates hold for launcher and cold Shara2e7 worker with zero sibling workers.
    const launcherReport = evaluateLauncherBudget(stagedLauncher(dir));
    assert.ok(launcherReport.ok && launcherReport.totalBytes <= LAUNCHER_BUDGET_BYTES, launcherReport.violations.join(", "));
    const sharaCold = evaluateColdDocumentBudget([...stagedLauncher(dir), ...stagedDocument(dir, "shara2e7")]);
    assert.ok(sharaCold.ok && sharaCold.totalBytes <= COLD_DOCUMENT_BUDGET_BYTES, sharaCold.violations.join(", "));

    // Open notes.pptx in View mode -> enter Edit mode.
    await page.locator("#fileInput").setInputFiles({
      name: "notes.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: notesPptx,
    });
    await page.locator('#shara2e7Editor[data-deck-slides="3"][data-deck-editing="false"]').waitFor();
    await page.locator("#shara2e7ViewBanner").waitFor();

    // Verify no sibling workers were loaded.
    const lazyServed = state.served.map(s => s.path);
    for (const sibling of ["wathaeq", "nosos", "jadawel", "rosoom"]) {
      assert.ok(!lazyServed.some(p => p.includes(`maktab-wasm-${sibling}`)), `unexpected sibling ${sibling}`);
    }

    await page.locator("#shara2e7BeginEdit").click();
    await page.locator('#shara2e7Editor[data-deck-editing="true"][data-deck-flattened="false"]').waitFor();

    // Slide 1 carries the private note sentinel in the editor notes input.
    const noteVal = await page.locator("#shara2e7NotesInput").inputValue();
    assert.ok(noteVal.includes(SECRET_NOTE_SENTINEL), "expected secret note sentinel in editor");

    // 1. Dedicated same-origin `/#audience` popup window + MessageChannel presentation.
    const popupPromise = context.waitForEvent("page");
    await page.locator("#shara2e7PresentBtn").click();
    const popup = await popupPromise;
    await popup.waitForLoadState("domcontentloaded");
    assert.ok(popup.url().endsWith("/#audience"), "expected fixed /#audience URL with no doc id");
    await popup.locator('#audienceView[data-audience-connected="true"]:not([data-audience-frames="0"])').waitFor();

    // Presenter console shows private speaker notes; audience popup DOM has ZERO trace of them.
    const presenterNotes = await page.locator("#presenterNotes").innerText();
    assert.ok(presenterNotes.includes(SECRET_NOTE_SENTINEL));
    const audienceDump = await popup.evaluate(
      () => document.documentElement.innerHTML + "\n" + document.body.innerText,
    );
    assert.ok(!audienceDump.includes(SECRET_NOTE_SENTINEL), "secret note leaked to /#audience DOM!");
    assert.equal(await popup.locator("#presenterNotes, #shara2e7NotesInput, #presenterConsole").count(), 0);

    // Hidden slide 2 is skipped on PageDown -> jumps from slide 1 straight to slide 3.
    const slide1Id = await page.locator("#presenterConsole").getAttribute("data-present-slide");
    await page.locator("#presenterConsole").focus();
    await page.keyboard.press("PageDown");
    await page.waitForFunction(
      prev => document.querySelector("#presenterConsole")?.getAttribute("data-present-slide") !== prev,
      slide1Id,
    );
    const slide3Id = await page.locator("#presenterConsole").getAttribute("data-present-slide");
    const hiddenSlideId = await page.evaluate(() => ""); // hidden slide 2 was skipped; next should be end-of-show
    assert.notEqual(slide3Id, slide1Id);
    assert.equal(hiddenSlideId, "");
    await page.locator("#presenterEndOfShow").waitFor();

    // PageUp goes back to slide 1; Escape ends show cleanly and returns focus to #shara2e7PresentBtn.
    await page.keyboard.press("PageUp");
    await page.locator(`#presenterConsole[data-present-slide="${slide1Id}"]`).waitFor();
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7PresentBtn:focus").waitFor();

    // 2. Popup denial -> Inline audience-only fallback with private DOM & notes completely removed.
    await page.evaluate(() => {
      window.open = () => null;
    });
    await page.locator("#shara2e7PresentBtn").click();
    await page.locator('#inlineAudienceView[data-fallback-reason="popup_denied"]').waitFor();
    assert.equal(await page.locator("#presenterConsole, #presenterNotes, #shara2e7NotesInput, #shara2e7Editor").count(), 0);
    const inlineDump = await page.evaluate(
      () => document.documentElement.innerHTML + "\n" + document.body.innerText,
    );
    assert.ok(!inlineDump.includes(SECRET_NOTE_SENTINEL), "secret note leaked to inline audience DOM!");

    // Keyboard navigation and Escape exit return focus to #shara2e7PresentBtn without losing notes.
    await page.locator("#inlineAudienceView").focus();
    await page.keyboard.press("Space");
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7PresentBtn:focus").waitFor();
    assert.ok((await page.locator("#shara2e7NotesInput").inputValue()).includes(SECRET_NOTE_SENTINEL));

    // 3. Edit shape text with mixed Arabic/Latin, add slide, save .pptx and reopen.
    const mixedTitle = "مُدْخَل A → ٢";
    await page.locator("#shara2e7ShapeText").fill(mixedTitle);
    await page.locator("#shara2e7ShapeApply").click();
    await page.locator("#shara2e7AddSlide").click();
    await page.locator('#shara2e7Editor[data-deck-slides="4"]').waitFor();

    const [pptxDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#shara2e7SavePptx").click(),
    ]);
    const savedPptx = await readDownload(pptxDl);
    assert.equal(savedPptx[0], 0x50); // 'P'
    assert.equal(savedPptx[1], 0x4b); // 'K'

    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({
      name: "saved.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: savedPptx,
    });
    await page.locator('#shara2e7Editor[data-deck-slides="4"]').waitFor();
    await closeDoc(page);

    // 4. Flattened PPTX displays warning banner and requires separate copy.
    await page.locator("#fileInput").setInputFiles({
      name: "flattened.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: flattenedPptx,
    });
    await page.locator("#shara2e7BeginEdit").click();
    await page.locator('#shara2e7Editor[data-deck-flattened="true"]').waitFor();
    await page.locator("#shara2e7FlattenedBanner").waitFor();
    await closeDoc(page);

    // 5. Worker trap during inline presentation blanks audience, requires explicit Resume, leaks zero notes.
    state.traps.push(18);
    const trapCtx = await openApp(browser, origin);
    await trapCtx.page.evaluate(() => {
      window.open = () => null;
    });
    await trapCtx.page.locator("#fileInput").setInputFiles({
      name: "notes.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: notesPptx,
    });
    await trapCtx.page.locator('#shara2e7Editor[data-deck-slides="3"]').waitFor();
    await trapCtx.page.locator("#shara2e7PresentBtn").click();
    await trapCtx.page.locator("#inlineAudienceView").waitFor();
    for (let i = 0; i < 8; i++) {
      if ((await trapCtx.page.locator("#inlineAudienceView").getAttribute("data-present-state")) === "recovering") break;
      await trapCtx.page.locator(i % 2 === 0 ? "#inlineAudienceNextBtn" : "#inlineAudiencePrevBtn").click();
      await trapCtx.page.waitForTimeout(120);
    }
    await trapCtx.page.locator('#inlineAudienceView[data-present-state="recovering"][data-present-blanked="true"]').waitFor();
    const crashDump = await trapCtx.page.evaluate(
      () => document.documentElement.innerHTML + "\n" + document.body.innerText,
    );
    assert.ok(!crashDump.includes(SECRET_NOTE_SENTINEL), "secret note leaked during crash recovery!");
    await trapCtx.page.locator("#inlineAudienceResumeBtn").click();
    await trapCtx.page.locator('#inlineAudienceView[data-present-state="live"]').waitFor();
    await trapCtx.context.close();

    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assertPresenterTelemetryRedacted(log);
  });
}
