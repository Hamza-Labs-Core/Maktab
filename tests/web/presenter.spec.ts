/**
 * S01-06 browser contract (Shara2e7): presentation editor backed by upstream `shara2e7-core` +
 * `shara2e7-render`, view/edit transition, slide sorter add/reorder/hide, pointer move/resize/rotate
 * + Arrow/Shift+Arrow nudge, Arabic/mixed shape text + private speaker notes, save & reopen `.pptx`,
 * flattened import warning, dedicated same-origin `/#audience` popup with verified `MessageChannel`
 * & nonce, cross-origin rejection, channel payload inspection, audience reload reconnect, popup-close
 * telemetry (`popup_closed`) & resume reopen, fullscreen denial (`fullscreen_denied`), PowerPoint
 * document-level & audience-window clicker keys (`B`, `W`, `number+Enter`, `Home`, `End`, `Backspace`,
 * `PageUp`/`PageDown`), popup-denial inline fallback with zero notes in DOM, hidden-slide skipping,
 * focus return on Exit, worker-crash blanking + explicit Resume, budget gates, and redacted telemetry
 * across Chromium, Firefox, and WebKit.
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
  // P3: Instrument MessagePort.prototype.postMessage across every window in this context
  // so tests can inspect actual audience channel payloads for private speaker notes.
  await context.addInitScript(() => {
    const records: string[] = [];
    (window as unknown as { __maktabChannelPayloads: string[] }).__maktabChannelPayloads = records;
    const orig = MessagePort.prototype.postMessage;
    MessagePort.prototype.postMessage = function (message: unknown, ...rest: unknown[]) {
      try {
        const decoder = new TextDecoder("utf-8", { fatal: false });
        if (message && typeof message === "object") {
          for (const [k, v] of Object.entries(message as Record<string, unknown>)) {
            if (typeof v === "string") {
              records.push(`${k}:${v}`);
            } else if (v instanceof ArrayBuffer) {
              const slice = new Uint8Array(v, 0, Math.min(v.byteLength, 2048));
              records.push(`${k}:len=${v.byteLength}:${decoder.decode(slice)}`);
            }
          }
        } else if (typeof message === "string") {
          records.push(message);
        }
      } catch {
        // Never interfere with transfer semantics.
      }
      return orig.apply(this, [message, ...(rest as [])]);
    };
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

  test(name + " Shara2e7 editor & presenter: notes privacy, PowerPoint keys, reconnect, popup-close, fullscreen denial, pointer parity, save/reopen and crash recovery", async t => {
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

    // Slide 1 carries the private note sentinel in the editor notes input (loaded via SlideDetail).
    await page.waitForFunction(
      sentinel => (document.querySelector("#shara2e7NotesInput") as HTMLTextAreaElement | null)?.value.includes(sentinel),
      SECRET_NOTE_SENTINEL,
    );

    // Read real slide IDs from the slide sorter (slide 0 = intro, slide 1 = hidden, slide 2 = closing).
    const slide1Id = await page.locator("#shara2e7SlideList .slide-sorter-item").nth(0).getAttribute("data-slide-id");
    const hiddenSlideId = await page.locator("#shara2e7SlideList .slide-sorter-item").nth(1).getAttribute("data-slide-id");
    const slide2HiddenAttr = await page.locator("#shara2e7SlideList .slide-sorter-item").nth(1).getAttribute("data-slide-hidden");
    const slide3Id = await page.locator("#shara2e7SlideList .slide-sorter-item").nth(2).getAttribute("data-slide-id");
    assert.ok(slide1Id && hiddenSlideId && slide3Id, "expected real slide IDs");
    assert.equal(slide2HiddenAttr, "true", "expected second slide to be hidden");

    // 1. Dedicated same-origin `/#audience` popup window + verified MessageChannel presentation.
    const popupPromise = context.waitForEvent("page");
    await page.locator("#shara2e7PresentBtn").click();
    const popup = await popupPromise;
    await popup.waitForLoadState("domcontentloaded");
    assert.ok(popup.url().endsWith("/#audience"), "expected fixed /#audience URL with no doc id");
    await popup.locator('#audienceView[data-audience-connected="true"]:not([data-audience-frames="0"])').waitFor();
    await page.locator('#presenterConsole[data-present-state="live"]').waitFor();

    // Presenter console shows private speaker notes; audience popup DOM & MessageChannel payloads have ZERO trace of them.
    const presenterNotes = await page.locator("#presenterNotes").innerText();
    assert.ok(presenterNotes.includes(SECRET_NOTE_SENTINEL));
    const audienceDump = await popup.evaluate(
      () => document.documentElement.innerHTML + "\n" + document.body.innerText,
    );
    assert.ok(!audienceDump.includes(SECRET_NOTE_SENTINEL), "secret note leaked to /#audience DOM!");
    assert.equal(await popup.locator("#presenterNotes, #shara2e7NotesInput, #presenterConsole").count(), 0);

    const presenterChannelPayloads = await page.evaluate(
      () => (window as unknown as { __maktabChannelPayloads?: string[] }).__maktabChannelPayloads ?? [],
    );
    assert.ok(presenterChannelPayloads.length > 0, "expected observed MessagePort frames on channel");
    for (const payload of presenterChannelPayloads) {
      assert.ok(!payload.includes(SECRET_NOTE_SENTINEL), "secret note sentinel leaked onto MessageChannel payload!");
    }

    // P3: Cross-origin handshake forgery is ignored by both presenter and audience windows.
    await popup.evaluate(() => {
      window.dispatchEvent(
        new MessageEvent("message", {
          origin: "https://evil.example",
          data: { type: "maktab-audience-init", nonce: "0123456789abcdef0123456789abcdef" },
        }),
      );
    });
    await page.evaluate(() => {
      window.dispatchEvent(
        new MessageEvent("message", {
          origin: "https://evil.example",
          data: { type: "maktab-audience-ready", nonce: "0123456789abcdef0123456789abcdef" },
        }),
      );
    });
    assert.equal(await popup.locator("#audienceView").getAttribute("data-audience-connected"), "true");

    // P3 & P2.2: Hidden slide 2 is skipped on PageDown -> jumps from slide1Id straight to slide3Id (never hiddenSlideId).
    assert.equal(await page.locator("#presenterConsole").getAttribute("data-present-slide"), slide1Id);
    await page.keyboard.press("PageDown");
    await page.locator(`#presenterConsole[data-present-slide="${slide3Id}"]`).waitFor();
    assert.notEqual(await page.locator("#presenterConsole").getAttribute("data-present-slide"), hiddenSlideId);
    await page.locator("#presenterEndOfShow").waitFor();

    // P2.2: PowerPoint document-level keys in presenter window (B black, W white, Home, End, number+Enter, Backspace).
    await page.keyboard.press("b");
    await page.locator('#presenterConsole[data-present-blank-mode="black"]').waitFor();
    await popup.locator('#audienceView[data-audience-blank-mode="black"]').waitFor();
    await page.keyboard.press("w");
    await page.locator('#presenterConsole[data-present-blank-mode="white"]').waitFor();
    await popup.locator('#audienceView[data-audience-blank-mode="white"]').waitFor();
    await page.keyboard.press("w");
    await page.locator('#presenterConsole[data-present-blank-mode="none"]').waitFor();
    await page.keyboard.press("Home");
    await page.locator(`#presenterConsole[data-present-slide="${slide1Id}"]`).waitFor();
    await page.keyboard.press("End");
    await page.locator(`#presenterConsole[data-present-slide="${slide3Id}"]`).waitFor();
    await page.keyboard.press("Backspace");
    await page.locator(`#presenterConsole[data-present-slide="${slide1Id}"]`).waitFor();
    await page.keyboard.press("2");
    await page.keyboard.press("Enter");
    await page.locator(`#presenterConsole[data-present-slide="${slide3Id}"]`).waitFor();
    await page.keyboard.press("PageUp");
    await page.locator(`#presenterConsole[data-present-slide="${slide1Id}"]`).waitFor();

    // P2.2: Keys/clicker work when the AUDIENCE window has focus (forwarded as AudienceNavIntent).
    await popup.bringToFront();
    await popup.locator("#audienceView").click();
    await popup.keyboard.press("PageDown");
    await page.locator(`#presenterConsole[data-present-slide="${slide3Id}"]`).waitFor();
    await popup.keyboard.press("Backspace");
    await page.locator(`#presenterConsole[data-present-slide="${slide1Id}"]`).waitFor();
    await popup.keyboard.press("w");
    await popup.locator('#audienceView[data-audience-blank-mode="white"]').waitFor();
    await popup.keyboard.press("w");
    await popup.locator('#audienceView[data-audience-blank-mode="none"]').waitFor();

    // P2.4: Reloading the audience popup re-handshakes with a fresh presenter nonce and resumes frames.
    await popup.reload();
    await popup.waitForLoadState("domcontentloaded");
    await popup.locator('#audienceView[data-audience-connected="true"]:not([data-audience-frames="0"])').waitFor();

    // P2.5: Closing the audience popup logs `popup_closed` (never `worker_trap`), and Resume reopens it.
    await popup.close();
    await page.locator('#presenterConsole[data-present-state="recovering"][data-fallback-reason="popup_closed"]').waitFor();
    assert.ok(
      log.some(line => line.includes('"fallback_reason":"popup_closed"')),
      "expected telemetry with fallback_reason=popup_closed",
    );
    const reopenedPromise = context.waitForEvent("page");
    await page.locator("#presenterResumeBtn").click();
    const reopenedPopup = await reopenedPromise;
    await reopenedPopup.waitForLoadState("domcontentloaded");
    await reopenedPopup.locator('#audienceView[data-audience-connected="true"]:not([data-audience-frames="0"])').waitFor();
    await page.locator('#presenterConsole[data-present-state="live"]').waitFor();

    // P2.3: Fullscreen refusal reports `fullscreen_denied` and switches cleanly to inline audience-only view.
    await reopenedPopup.evaluate(() => {
      Element.prototype.requestFullscreen = () => Promise.reject(new DOMException("denied", "NotAllowedError"));
    });
    await page.locator("#presenterFullscreenBtn").click();
    await page.locator('#inlineAudienceView[data-fallback-reason="fullscreen_denied"]').waitFor();
    assert.ok(
      log.some(line => line.includes('"fallback_reason":"fullscreen_denied"')),
      "expected telemetry with fallback_reason=fullscreen_denied",
    );
    const fsFallbackDump = await page.evaluate(
      () => document.documentElement.innerHTML + "\n" + document.body.innerText,
    );
    assert.ok(!fsFallbackDump.includes(SECRET_NOTE_SENTINEL), "secret note leaked on fullscreen denial fallback!");

    // Escape exits cleanly and returns focus to #shara2e7PresentBtn.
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
    await page.keyboard.press("Space");
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7PresentBtn:focus").waitFor();
    assert.ok((await page.locator("#shara2e7NotesInput").inputValue()).includes(SECRET_NOTE_SENTINEL));

    // P2.6: Shara2e7 editor pointer move, resize handle, rotate handle, and Arrow / Shift+Arrow nudge.
    await page.locator("#shara2e7ShapeList button").first().click();
    await page.locator("#shara2e7SelectionOverlay").waitFor();
    await page.locator("#pdfViewport").scrollIntoViewIfNeeded();
    const shapeXBefore = Number(await page.locator("#shara2e7SelectionOverlay").getAttribute("data-shape-x"));
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(
      prev => Number(document.querySelector("#shara2e7SelectionOverlay")?.getAttribute("data-shape-x")) > prev,
      shapeXBefore,
    );
    const shapeYBefore = Number(await page.locator("#shara2e7SelectionOverlay").getAttribute("data-shape-y"));
    await page.keyboard.press("Shift+ArrowDown");
    await page.waitForFunction(
      prev => Number(document.querySelector("#shara2e7SelectionOverlay")?.getAttribute("data-shape-y")) >= prev + 35,
      shapeYBefore,
    );
    // Pointer move drag directly on the Shara2e7 shape inside #engineCanvas.
    const shapeXBeforeDrag = Number(await page.locator("#shara2e7SelectionOverlay").getAttribute("data-shape-x"));
    const overlayBox = await page.locator("#shara2e7SelectionOverlay").boundingBox();
    assert.ok(overlayBox, "expected Shara2e7 selection overlay");
    await page.mouse.move(overlayBox.x + overlayBox.width / 2, overlayBox.y + overlayBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(overlayBox.x + overlayBox.width / 2 + 45, overlayBox.y + overlayBox.height / 2 + 25, { steps: 5 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#shara2e7SelectionOverlay")?.getAttribute("data-shape-x")) > prev,
      shapeXBeforeDrag,
    );
    // Pointer resize handle drag on Shara2e7 shape.
    const shapeWBefore = Number(await page.locator("#shara2e7SelectionOverlay").getAttribute("data-shape-w"));
    await page.locator("#shara2e7ResizeHandle").scrollIntoViewIfNeeded();
    const sharaResize = await page.locator("#shara2e7ResizeHandle").boundingBox();
    assert.ok(sharaResize, "expected Shara2e7 resize handle");
    await page.mouse.move(sharaResize.x + sharaResize.width / 2, sharaResize.y + sharaResize.height / 2);
    await page.mouse.down();
    await page.mouse.move(sharaResize.x + sharaResize.width / 2 + 45, sharaResize.y + sharaResize.height / 2 + 25, { steps: 5 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#shara2e7SelectionOverlay")?.getAttribute("data-shape-w")) > prev,
      shapeWBefore,
    );
    // Pointer rotate handle drag on Shara2e7 shape.
    const shapeAngleBefore = Number(await page.locator("#shara2e7SelectionOverlay").getAttribute("data-shape-angle"));
    await page.locator("#shara2e7RotateHandle").scrollIntoViewIfNeeded();
    const sharaRotate = await page.locator("#shara2e7RotateHandle").boundingBox();
    assert.ok(sharaRotate, "expected Shara2e7 rotate handle");
    await page.mouse.move(sharaRotate.x + sharaRotate.width / 2, sharaRotate.y + sharaRotate.height / 2);
    await page.mouse.down();
    await page.mouse.move(sharaRotate.x + sharaRotate.width / 2 + 80, sharaRotate.y + sharaRotate.height / 2 + 80, { steps: 6 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#shara2e7SelectionOverlay")?.getAttribute("data-shape-angle")) !== prev,
      shapeAngleBefore,
    );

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
