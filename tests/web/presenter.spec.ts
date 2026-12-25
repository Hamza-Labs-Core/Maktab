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
import { crc32, deflateSync, gzipSync } from "node:zlib";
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
import { aTextEnteredAgainIsNotShownWhereItWas, typedTextStaysWhenTheEngineIsLate } from "./scene-kit.ts";
import { auditIcons } from "./icons.ts";
import {
  aWordFinishedLateStaysInItsText, boldHasMoreInk, inkOfFour,
  breakWorker, closingAsksAboutTypedText, digitsKeepTheFile, dragBy, fieldHasTheEngineFonts, handleNames, holdWorker, keysLeaveAReturnedTextAlone, theFrameGivesWayToOtherShapes, theFrameHoldsATextOnACard, theFrameLosesNoLetter, theFrameMovesTheShapeWhileTyping, theFrameTakesOnlyTheMainButton, aRefusedTextMovesWithItsShape, longNamesKeepTheirStart, nextSlideIsShown, num, openText, pressRecoverWhileItGetsReady, recoveryButtons, slowTextIsSavedAfterStay, tap, textIsOver, typedTextOutlivesAFault,
  textStaysInSight, theKeysUndoAndRedo, thePictureKeepsItsSize, pressStep, watchStepKeys, typeOver, waitNum, wholePage,
} from "./scene-kit.ts";
import { unzip, zip } from "./nosos-kit.ts";

const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
const notesPptx = readFileSync(new URL("./fixtures/notes.pptx", import.meta.url));
const flattenedPptx = readFileSync(new URL("./fixtures/flattened.pptx", import.meta.url));
const macrosPptx = readFileSync(new URL("./fixtures/macros.pptx", import.meta.url));
const fittedPptx = readFileSync(new URL("./fixtures/fitted.pptx", import.meta.url));
const boldPptx = readFileSync(new URL("./fixtures/bold.pptx", import.meta.url));
/** One slide with two boxes, each a slide number. */
const fieldsPptx = readFileSync(new URL("./fixtures/fields.pptx", import.meta.url));
/** The same with macros. */
const macrosFieldsPptx = readFileSync(new URL("./fixtures/macros-fields.pptx", import.meta.url));
const gradientPptx = readFileSync(new URL("./fixtures/gradient.pptx", import.meta.url));
/** Six objects: a picture, a gradient, a pattern and a color as fill, a thin outline, and text in two sizes. */
const fillsPptx = readFileSync(new URL("./fixtures/fills.pptx", import.meta.url));
/**
 * Seven objects: a rectangle with the outline of its style, one with that of its layout, a group
 * of a rounded rectangle with the outline of its style and an ellipse with its own, a connector,
 * a rectangle with text, a style and an outline of its own, and a connector with the line of its
 * style. The lines of the theme are 0.75, 2 and 3 points wide.
 */
const outlinesPptx = readFileSync(new URL("./fixtures/styled-outlines.pptx", import.meta.url));

/** `count` shapes on one slide, each filled with another photo of 3000 by 2000 pixels. */
function photosPptx(count: number): Buffer {
  const [w, h] = [3000, 2000];
  const chunk = (kind: string, body: Buffer) => {
    const [size, sum, named] = [Buffer.alloc(4), Buffer.alloc(4), Buffer.concat([Buffer.from(kind, "latin1"), body])];
    size.writeUInt32BE(body.length);
    sum.writeUInt32BE(crc32(named));
    return Buffer.concat([size, named, sum]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(w, 0);
  head.writeUInt32BE(h, 4);
  head.set([8, 2], 8);
  const photo = (n: number) => {
    const rows = Buffer.alloc((w * 3 + 1) * h);
    for (let y = 0; y < h; y += 1) {
      const at = y * (w * 3 + 1);
      rows.fill(Buffer.from([(n * 37 + (y >> 3)) & 255, (n * 91) & 255, (y >> 2) & 255]), at + 1, at + 1 + w * 3);
    }
    return Buffer.concat([
      Buffer.from("\x89PNG\r\n\x1a\n", "latin1"),
      chunk("IHDR", head), chunk("IDAT", deflateSync(rows, { level: 1 })), chunk("IEND", Buffer.alloc(0)),
    ]);
  };
  const parts = unzip(fillsPptx);
  const [slide, rels] = ["ppt/slides/slide1.xml", "ppt/slides/_rels/slide1.xml.rels"];
  const xml = parts.get(slide)!.toString();
  const one = xml.match(/<p:sp>[^]*?<\/p:sp>/)![0];
  const shapes = Array.from({ length: count }, (_, n) => one
    .replace('id="2" name="Picture"', `id="${n + 2}" name="Photo ${n + 1}"`)
    .replace("rId9", `rId${n + 100}`)
    .replace(/<a:off [^>]*\/><a:ext [^>]*\/>/, `<a:off x="${300_000 + (n % 5) * 1_720_000}" y="${300_000 + Math.floor(n / 5) * 1_150_000}"/><a:ext cx="1600000" cy="1050000"/>`)
    .replace(/<a:t>[^<]*/, `<a:t>Photo ${n + 1}`));
  parts.set(slide, Buffer.from(xml.slice(0, xml.indexOf("<p:sp>")) + shapes.join("") + xml.slice(xml.lastIndexOf("</p:sp>") + 7)));
  const type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
  parts.set(rels, Buffer.from(parts.get(rels)!.toString().replace("</Relationships>", shapes.map((_, n) =>
    `<Relationship Id="rId${n + 100}" Type="${type}" Target="../media/photo${n + 1}.png"/>`).join("") + "</Relationships>")));
  shapes.forEach((_, n) => parts.set(`ppt/media/photo${n + 1}.png`, photo(n)));
  return zip([...parts]);
}

const SECRET_NOTE_SENTINEL = "MAKTAB_PRIVATE_NOTE_SENTINEL_S0106";

async function serve(t: TestContext) {
  const state = {
    served: [] as Array<{ path: string; bytes: number }>,
    traps: [] as number[],
    /** The bold font is not answered before this is done. */
    bold: Promise.resolve(),
  };
  const server = createServer(async (req, res) => {
    const reqPath = req.url!;
    if (reqPath.startsWith("/assets/pack-weights.")) await state.bold;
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

/** The size of the picture for a 16:9 slide on the editor's page: the pixels it covers. */
function slideOnScreen(page: Page) {
  return page.evaluate(() => {
    const { clientWidth, clientHeight } = document.querySelector("#engineCanvas")!;
    const edge = Math.min(2048, Math.max(320, Math.round(Math.max(clientWidth, clientHeight) * devicePixelRatio)));
    return [edge, Math.round(edge * 9 / 16)];
  });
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
    /MAKTAB_PRIVATE_NOTE_SENTINEL_S0106|HIDDEN_NOTE_SENTINEL|CLOSING_PRIVATE_NOTE|FLAT_NOTE_SENTINEL|notes\.pptx|flattened\.pptx|gradient\.pptx/,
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

/**
 * Open the list of objects with the mouse. A click that leaves it closed fails with what
 * the page saw of that click: where each event landed and where the summary was then.
 */
async function clickObjectsOpen(page: Page) {
  await page.evaluate(() => {
    const seen: string[] = [];
    (window as unknown as { __objectClicks: string[] }).__objectClicks = seen;
    for (const type of ["mousedown", "mouseup", "click", "toggle"]) {
      document.addEventListener(type, (ev) => {
        const at = ev.target instanceof Element ? ev.target.id || ev.target.tagName : "document";
        const y = ev instanceof MouseEvent ? ev.clientY : null;
        const top = document.querySelector("#slideObjectsTitle")?.getBoundingClientRect().top;
        seen.push(`${type} on ${at}, y ${y}, summary top ${top}, prevented ${ev.defaultPrevented}`);
      }, true);
    }
  });
  await page.locator("#slideObjectsTitle").click();
  try {
    await page.locator("#slideObjects[open]").waitFor();
  } catch (error) {
    const seen = await page.evaluate(() => (window as unknown as { __objectClicks: string[] }).__objectClicks);
    throw new Error("the list of objects stayed closed after a click: " + JSON.stringify(seen), { cause: error });
  }
}

const SCENE = { list: "#shara2e7ShapeList button", box: "#shara2e7SelectionOverlay", at: "data-shape-", app: "shara2e7" } as const;

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  /** notes.pptx, or another deck, open for editing with its first shape selected. */
  async function openNotes(t: TestContext, first: Buffer = notesPptx, bold?: Promise<void>) {
    const { origin, state } = await serve(t);
    if (bold) state.bold = bold;
    const browser = await engine.launch();
    t.after(() => browser.close());
    const app = await openApp(browser, origin);
    const open = '#shara2e7Editor[data-deck-slides="3"][data-deck-editing="true"]';
    // A saved deck has as many slides as the first one.
    const load = async (buffer: Buffer = first) => {
      await app.page.locator("#fileInput").setInputFiles({
        name: "notes.pptx",
        mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        buffer,
      });
      await app.page.locator("#shara2e7BeginEdit").click();
      const single = '#shara2e7Editor[data-deck-slides="1"][data-deck-editing="true"]';
      const isSingle = first !== notesPptx || [macrosPptx, fieldsPptx, macrosFieldsPptx].includes(buffer);
      await app.page.locator(isSingle ? single : open).waitFor();
      // Only setup here: the keyboard opens the list wherever the summary is on screen.
      if (!(await app.page.locator("#slideObjects[open]").count())) {
        await app.page.locator("#slideObjectsTitle").press("Enter");
      }
      await app.page.locator("#slideObjects[open]").waitFor();
      await app.page.locator("#shara2e7ShapeList button").first().click();
      await app.page.locator("#shara2e7EditText:enabled").waitFor();
    };
    await load();
    return { ...app, open, load };
  }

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

    // P2.3: A full screen refusal is said in the audience window. The window, the console
    // and the notes all stay.
    const popupLog: string[] = [];
    reopenedPopup.on("console", msg => popupLog.push(msg.text()));
    await reopenedPopup.evaluate(() => {
      Element.prototype.requestFullscreen = () => Promise.reject(new DOMException("denied", "NotAllowedError"));
    });
    await page.locator("#presenterFullscreenBtn").click();
    assert.match(await page.locator("#presenterFullscreenNote").innerText(), /Click for full screen/);
    // The show is live, so the button is off the slide until the pointer moves.
    await reopenedPopup.locator('#audienceView[data-audience-prompt="idle"]').waitFor();
    await reopenedPopup.mouse.move(40, 40);
    await reopenedPopup.mouse.move(80, 80);
    await reopenedPopup.locator("#audienceFullscreenBtn").click();
    await reopenedPopup.locator("#audienceFullscreenNote:not(:empty)").waitFor();
    assert.match(await reopenedPopup.locator("#audienceFullscreenNote").innerText(), /did not allow full screen/);
    assert.ok(
      popupLog.some(line => line.includes('"fallback_reason":"fullscreen_denied"')),
      "expected telemetry with fallback_reason=fullscreen_denied",
    );
    assert.equal(reopenedPopup.isClosed(), false, "a refusal must not close the audience window");
    assert.equal(await page.locator("#inlineAudienceView").count(), 0);
    assert.equal(await page.locator("#presenterConsole").getAttribute("data-present-state"), "live");
    assert.ok((await page.locator("#presenterNotes").innerText()).includes(SECRET_NOTE_SENTINEL));
    await page.locator("#presenterConsole").focus();
    await page.keyboard.press("PageDown");
    await page.locator(`#presenterConsole[data-present-slide="${slide3Id}"]`).waitFor();
    await page.keyboard.press("PageUp");
    await page.locator(`#presenterConsole[data-present-slide="${slide1Id}"]`).waitFor();

    // Escape exits cleanly and returns focus to #shara2e7PresentBtn.
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7PresentBtn:focus").waitFor();

    // 2. Popup denial -> Inline audience-only fallback with private DOM & notes completely removed.
    await page.evaluate(() => {
      window.open = () => null;
    });
    await page.locator("#shara2e7PresentBtn").click();
    await page.locator('#inlineAudienceView[data-fallback-reason="popup_denied"]').waitFor();
    // Ctrl+S saves during the slide show, and the show goes on.
    await Promise.all([page.waitForEvent("download"), page.keyboard.press("Control+s")]);
    assert.ok(await page.locator("#inlineAudienceView").isVisible());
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
    await clickObjectsOpen(page);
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
    await typeOver(page, mixedTitle);
    await page.locator("#shara2e7ShapeList").getByText(mixedTitle, { exact: true }).waitFor();
    await page.locator("#shara2e7AddSlide").click();
    await page.locator('#shara2e7Editor[data-deck-slides="4"]').waitFor();

    const [pptxDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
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

    // A slide with a gradient keeps it and is edited as it is, without the warning.
    await page.locator("#fileInput").setInputFiles({
      name: "gradient.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: gradientPptx,
    });
    await page.locator("#shara2e7BeginEdit").click();
    await page.locator('#shara2e7Editor[data-deck-editing="true"][data-deck-flattened="false"]').waitFor();
    await page.locator("#shara2e7FlattenedBanner").waitFor({ state: "hidden" });
    await closeDoc(page);

    // 5. Worker trap during inline presentation blanks audience, requires explicit Resume, leaks zero notes.
    // The bold font is one more message before the show starts.
    state.traps.push(19);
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
      // Keys, not clicks: the buttons turn off the moment the show stops.
      await trapCtx.page.keyboard.press(i % 2 === 0 ? "PageDown" : "PageUp");
      await trapCtx.page.waitForTimeout(120);
    }
    await trapCtx.page.locator('#inlineAudienceView[data-present-state="recovering"][data-present-blanked="true"]').waitFor();
    // Black, White, the pause key and the buttons cannot bring the show back.
    for (const key of ["b", "w", "b", "k", "PageDown"]) await trapCtx.page.keyboard.press(key);
    for (const btn of ["Next", "Prev", "Blank", "White"]) {
      assert.ok(await trapCtx.page.locator(`#inlineAudience${btn}Btn`).isDisabled(), btn + " must wait for Resume");
    }
    await trapCtx.page.locator(
      '#inlineAudienceView[data-present-state="recovering"][data-present-blank-mode="black"]',
    ).waitFor();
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
  test(name + " the show: full screen from the audience window, keys on focused buttons, reload while paused or blank, end card", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { context, page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "notes.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: notesPptx,
    });
    await page.locator('#shara2e7Editor[data-deck-slides="3"]').waitFor();
    // The audience window speaks the language of the presenter's window.
    await page.locator('#langToggle[data-lang="ar"]').click();
    await page.locator('html[lang="ar"]').waitFor();
    const [popup] = await Promise.all([context.waitForEvent("page"), page.locator("#shara2e7PresentBtn").click()]);
    const console_ = page.locator("#presenterConsole");
    const audience = popup.locator("#audienceView");
    await page.locator('#presenterConsole[data-present-state="live"]').waitFor();
    await popup.locator('#audienceView:not([data-audience-frames="0"])').waitFor();
    assert.equal(await popup.evaluate(() => document.documentElement.lang + document.documentElement.dir), "arrtl");
    const prompt = popup.locator("#audienceFullscreenBtn");
    // Once the first slide is shown the button leaves it at once: nothing covers the show.
    await popup.locator('#audienceView[data-audience-prompt="idle"]').waitFor();
    await prompt.waitFor({ state: "hidden" });
    // Moving the pointer brings it back.
    await popup.mouse.move(40, 40);
    await popup.mouse.move(80, 80);
    await popup.locator('#audienceView[data-audience-prompt="shown"]').waitFor();
    await prompt.waitFor();
    assert.match(await prompt.innerText(), /انقر لملء الشاشة/);
    await auditIcons(page, "ar");

    // A click, F and a double-click ask in this window. Chromium and Firefox really go
    // full screen without a display. WebKit may refuse a second window: then it says so.
    const full = popup.locator('#audienceView[data-audience-fullscreen="true"]');
    const windowed = popup.locator('#audienceView[data-audience-fullscreen="false"]');
    const refusal = popup.locator("#audienceFullscreenNote:not(:empty)");
    const asks = [
      () => prompt.click(),
      () => popup.keyboard.press("f"),
      () => audience.dblclick({ position: { x: 60, y: 60 } }),
    ];
    await popup.bringToFront();
    for (const ask of asks) {
      await ask();
      if (name === "webkit") {
        await full.or(refusal).first().waitFor();
      } else {
        await full.waitFor();
        assert.ok(await popup.evaluate(() => document.fullscreenElement === document.documentElement));
        assert.ok(await prompt.isHidden(), "the prompt is gone in full screen");
      }
      if (await full.count()) {
        await popup.keyboard.press("F");
        await windowed.waitFor();
        await prompt.waitFor();
      }
      assert.equal(popup.isClosed(), false);
      assert.equal(await console_.getAttribute("data-present-state"), "live");
      assert.equal(await page.locator("#presenterNotes").count(), 1);
    }

    // Enter and Space press the button that has the focus. They do not change the slide.
    await page.bringToFront();
    const first = await console_.getAttribute("data-present-slide");
    for (const [key, state] of [["Enter", "paused"], ["Space", "live"], ["Space", "paused"]] as const) {
      await page.locator("#presenterPauseBtn").focus();
      await page.keyboard.press(key);
      await page.locator(`#presenterConsole[data-present-state="${state}"]`).waitFor();
      assert.equal(await console_.getAttribute("data-present-slide"), first);
    }
    await page.locator("#presenterWhiteBtn").focus();
    await page.keyboard.press("Enter");
    await popup.locator('#audienceView[data-audience-blank-mode="white"]').waitFor();

    // Paused and white. Reloading the audience window changes neither, nor the timer.
    const time = await page.locator("#presenterTimer").innerText();
    await popup.reload();
    await popup.locator('#audienceView[data-audience-connected="true"][data-audience-blank-mode="white"]').waitFor();
    await page.waitForTimeout(1_200);
    assert.equal(await console_.getAttribute("data-present-state"), "paused");
    assert.equal(await console_.getAttribute("data-present-blank-mode"), "white");
    assert.equal(await page.locator("#presenterTimer").innerText(), time);
    await page.locator("#presenterPauseBtn").click();
    await page.locator('#presenterConsole[data-present-state="live"][data-present-blank-mode="white"]').waitFor();

    // With the focus on the console itself, Space goes on. Past the last slide comes the
    // end card, and one more Next leaves the show.
    await console_.focus();
    await page.keyboard.press("Space");
    await page.locator(`#presenterConsole:not([data-present-slide="${first}"])`).waitFor();
    await page.keyboard.press("Space");
    await page.locator('#presenterConsole[data-present-end-card="true"]').waitFor();
    const closed = popup.waitForEvent("close");
    await page.keyboard.press("Space");
    await page.locator("#shara2e7PresentBtn:focus").waitFor();
    await closed;
    assert.deepEqual(errors, []);
  });

  test(name + " slides: text is saved on leaving, Undo takes it back, handles follow PowerPoint, icons in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "notes.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: notesPptx,
    });
    await page.locator("#shara2e7BeginEdit").click();
    await page.locator('#shara2e7Editor[data-deck-editing="true"]').waitFor();
    const value = (id: string, want: string) => page.waitForFunction(
      ([el, text]) => (document.getElementById(el!) as HTMLInputElement | null)?.value === text,
      [id, want],
    );
    const slide = (i: number) => page.locator("#shara2e7SlideList .slide-sorter-item").nth(i).locator(".slide-select-btn");
    const shape = (i: number) => page.locator("#shara2e7ShapeList button").nth(i);
    const box = "#shara2e7SelectionOverlay";
    await clickObjectsOpen(page);
    await shape(0).waitFor();
    assert.ok(await page.locator("#shara2e7EditText").isDisabled());
    await shape(0).click();
    await page.locator(box).waitFor();

    for (const lang of ["ar", "en"]) {
      await page.evaluate(() => document.documentElement.lang) === lang
        || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      await page.locator(`html[lang="${lang}"]`).waitFor();
      await page.waitForFunction(
        ar => /[\u0600-\u06FF]/.test(document.querySelector("#shara2e7RotateHandle")?.getAttribute("aria-label") ?? "") === ar,
        lang === "ar",
      );
      const ids = (await auditIcons(page, lang)).map(i => i.id);
      for (const id of ["shara2e7PresentBtn", "shara2e7AddSlide", "btnSaveTop", "shara2e7ResizeHandle-n"]) {
        assert.ok(ids.includes(id), id + " should be an icon with a tooltip");
      }
      const names = await handleNames(page, box);
      assert.equal(names.length, 9, "8 sizes and 1 turn");
      assert.equal(new Set(names.map(h => h.label)).size, 9);
    }

    // Text and notes typed and left for another slide are there on the way back.
    const textOf = (i: number, want: string) => shape(i).getByText(want, { exact: true }).waitFor();
    await typeOver(page, "typed and left");
    await page.locator("#shara2e7NotesInput").fill("said and left");
    await slide(2).click();
    await page.waitForFunction(() =>
      (document.getElementById("shara2e7NotesInput") as HTMLTextAreaElement | null)?.value !== "said and left");
    await slide(0).click();
    await shape(0).click();
    await textOf(0, "typed and left");
    await value("shara2e7NotesInput", "said and left");

    // The same when another shape is selected. Undo shows the older text.
    await page.locator("#shara2e7AddShape").click();
    await shape(1).waitFor();
    await shape(0).click();
    await textOf(0, "typed and left");
    await typeOver(page, "second text");
    await shape(1).click();
    await shape(0).click();
    await textOf(0, "second text");
    assert.equal(await (await openText(page)).inputValue(), "second text");
    await page.locator("#shara2e7Undo:enabled").click();
    await textOf(0, "typed and left");

    // The top edge moves, the bottom edge stays.
    const at = async () => [
      await num(page, box, "data-shape-x"), await num(page, box, "data-shape-y"),
      await num(page, box, "data-shape-w"), await num(page, box, "data-shape-h"),
    ];
    const [x, y, w, h] = await at();
    await dragBy(page, "#shara2e7ResizeHandle-n", 30, -30, { keys: ["Alt"] });
    await page.waitForFunction(
      old => Number(document.querySelector("#shara2e7SelectionOverlay")?.getAttribute("data-shape-h")) > old + 5, h);
    const taller = await at();
    assert.ok(Math.abs(taller[1]! + taller[3]! - (y! + h!)) <= 2, "the bottom edge stays");
    assert.deepEqual([taller[0], taller[2]], [x, w]);
    await page.locator("#shara2e7Undo:enabled").click();
    await waitNum(page, box, "data-shape-h", h!);

    // A shaky click and the right button change nothing: the next Undo takes back the
    // text, not a move.
    await dragBy(page, "#shara2e7ResizeHandle", 2, 1);
    await dragBy(page, "#shara2e7ResizeHandle", 40, 40, { button: "right" });
    await page.keyboard.press("Escape");
    assert.deepEqual(await at(), [x, y, w, h]);
    assert.deepEqual(errors, []);
  });
  test(name + " view-only and truncated ODP copies preserve every byte", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page } = await openApp(browser, origin);
    await watchStepKeys(page);
    for (const truncated of [false, true]) {
      const mimeType = "application/vnd.oasis.opendocument.presentation";
      const depth = truncated ? 14 : 0;
      const xml = `<document-content><body><presentation><page name="One">${"<g>".repeat(depth)}<rect width="3cm" height="2cm"/>${"</g>".repeat(depth)}</page></presentation></body></document-content>`;
      const buffer = zip([["mimetype", Buffer.from(mimeType)], ["styles.xml", Buffer.from("<document-styles/>")],
        ["content.xml", Buffer.from(xml)]]);
      await page.locator("#fileInput").setInputFiles({ name: "view.odp", mimeType, buffer });
      await page.locator(`#shara2e7Editor[data-deck-slides="1"][data-deck-truncated="${truncated}"]`).waitFor();
      // The keys of Undo and Redo stay with the browser.
      await page.locator("#pdfViewport").focus();
      for (const keys of ["Control+z", "Control+y"]) await pressStep(page, keys, false);
      const save = page.locator("#btnSaveTop");
      assert.ok(await save.isEnabled());
      const [file] = await Promise.all([page.waitForEvent("download"), save.click()]);
      assert.deepEqual(await readDownload(file), buffer);
      assert.equal(file.suggestedFilename(), "view.odp");
      await page.locator("#btnCloseDoc").click();
      await page.locator("#btnOpenMain").waitFor();
    }
  });

  test(name + " scrolling the sorter paints slide thirteen", async t => {
    const { page } = await openNotes(t);
    for (let count = 4; count <= 13; count++) {
      // Append every copy so slide 13 cannot inherit an already-painted canvas.
      await page.locator("#shara2e7SlideList .slide-select-btn").last().click();
      await page.locator(`[data-slide-index="${count - 2}"].active`).waitFor();
      await page.locator("#shara2e7DuplicateSlide").click();
      await page.locator(`#shara2e7Editor[data-deck-slides="${count}"]`).waitFor();
    }
    const last = page.locator("#shara2e7SlideList canvas").last();
    await last.scrollIntoViewIfNeeded();
    await page.waitForFunction(() => {
      const c = document.querySelector<HTMLCanvasElement>('[data-slide-index="12"] canvas');
      if (!c) return false;
      const pixels = c.getContext("2d")!.getImageData(0, 0, c.width, c.height);
      return new Set(new Uint32Array(pixels.data.buffer)).size > 1;
    });
  });

  test(name + " reorders numbered slide previews by keyboard and menu", async t => {
    const { page } = await openNotes(t);
    const rows = page.locator("#shara2e7SlideList .slide-sorter-item");
    const id = await rows.first().getAttribute("data-slide-id");
    const moved = page.locator(`#shara2e7SlideList [data-slide-id="${id}"]`);
    await moved.locator(".slide-select-btn").press("Alt+ArrowDown");
    await page.locator(`[data-slide-id="${id}"][data-slide-index="1"]`).waitFor();
    await moved.locator(".slide-select-btn:focus").waitFor();
    await page.keyboard.press("Alt+ArrowDown");
    await page.locator(`[data-slide-id="${id}"][data-slide-index="2"] .slide-select-btn:focus`).waitFor();
    await page.keyboard.press("Alt+ArrowUp");
    await page.locator(`[data-slide-id="${id}"][data-slide-index="1"] .slide-select-btn:focus`).waitFor();
    await moved.locator("summary").click();
    await moved.locator("[data-slide-move-earlier]").click();
    await page.locator(`[data-slide-id="${id}"][data-slide-index="0"]`).waitFor();
    if (name === "chromium") {
      await moved.locator(".slide-select-btn").dragTo(rows.nth(2));
      await page.locator(`[data-slide-id="${id}"][data-slide-index="2"]`).waitFor();
    }
  });

  test(name + " digits 1 to 5 typed on a shape, the notes and the show keep the open deck", async t => {
    const { context, page, open } = await openNotes(t);
    await openText(page);
    for (const box of ["#sceneText", "#shara2e7NotesInput"]) {
      await digitsKeepTheFile(page, box, "notes.pptx", open);
      assert.match(await page.locator(box).inputValue(), /12345/);
    }
    const [popup] = await Promise.all([context.waitForEvent("page"), page.locator("#shara2e7PresentBtn").click()]);
    await page.locator('#presenterConsole[data-present-state="live"]').waitFor();
    for (const place of ["#presenterConsole", "#presenterNextBtn"]) {
      await digitsKeepTheFile(page, place, "notes.pptx", "#presenterConsole");
    }
    await popup.bringToFront();
    for (const digit of ["1", "2", "3", "4", "5"]) await popup.keyboard.press(digit);
    assert.ok(popup.url().endsWith("/#audience"));
    assert.equal(await page.locator('#presenterConsole[data-present-state="live"]').count(), 1);
  });

  test(name + " digits 1 to 5 pressed on the slide, the lists and the buttons keep the deck open", async t => {
    const { page, open } = await openNotes(t);
    for (const place of ["#pdfViewport", "#shara2e7SlideList .slide-select-btn", "#shara2e7AddSlide"]) {
      await digitsKeepTheFile(page, place, "notes.pptx", open);
    }
  });

  test(name + " a long name in the slide's list is cut at its end, in both languages", async t => {
    const { page, errors } = await openNotes(t);
    await longNamesKeepTheirStart(page, '#shara2e7ShapeList button');
    assert.deepEqual(errors, []);
  });

  test(name + " text is typed on the slide itself, and notes too: live, one undo step, kept when the show starts", async t => {
    const { context, page } = await openNotes(t);
    const box = "#shara2e7SelectionOverlay";
    const shape = page.locator("#shara2e7ShapeList button").first();
    const text = page.locator("#sceneText");
    const old = (await shape.locator("bdi").textContent()) ?? "";
    // No text is typed in the panel. The lists of colors and the width of an outline are the
    // only other fields there.
    const fields = '#shara2e7ShapesPanel input:not([type="color"], #shapeLineWidth), #shara2e7ShapesPanel textarea';
    assert.equal(await page.locator(fields).count(), 0);
    await page.locator(box).waitFor();
    const at = (await page.locator(box).boundingBox())!;
    await page.mouse.dblclick(at.x + at.width / 2, at.y + at.height / 2);
    await page.locator("#sceneText:focus").waitFor();
    await textIsOver(page, box);
    // Letters are as large as the engine draws them.
    assert.ok(await text.evaluate(el => parseFloat(getComputedStyle(el).fontSize)) > 8);
    const before = await text.inputValue();

    // Enter starts a paragraph, and the document follows without being asked.
    await page.keyboard.press("Control+End");
    await page.keyboard.type(" live");
    await page.keyboard.press("Enter");
    await page.keyboard.type("two");
    assert.equal(await text.inputValue(), before + " live\ntwo");
    await shape.getByText("two").waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    assert.ok(await text.evaluate(el => el === document.activeElement), "typing goes on");
    await fieldHasTheEngineFonts(page);
    await textStaysInSight(page, box, 0.04, () => page.keyboard.press("Escape"));
    await page.locator("#pdfViewport:focus").waitFor();
    await page.locator("#shara2e7Undo:enabled").click();
    await page.waitForFunction(
      want => document.querySelector("#shara2e7ShapeList bdi")?.textContent === want, old);

    // A tap on the selected shape, F2 in the list and the button open the text.
    await tap(page, box);
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.press("Escape");
    // From the list, the caret goes back to the entry it came from, also when the list is
    // made anew because the text has changed.
    for (const typed of ["", "!"]) {
      await shape.press("F2");
      await page.locator("#sceneText:focus").waitFor();
      if (typed) await page.keyboard.type(typed);
      await page.keyboard.press("Escape");
      await page.locator("#shara2e7ShapeList button:focus").getByText(old + typed, { exact: true }).waitFor();
    }
    await page.locator("#shara2e7EditText").click();
    await page.locator("#sceneText:focus").waitFor();
    await text.fill("مرحبا");
    assert.equal(await text.getAttribute("dir"), "rtl");
    await shape.getByText("مرحبا").waitFor();

    // Notes are in the document as they are typed: one step, taken back as one.
    const rev = () => num(page, "#shara2e7Editor", "data-deck-rev");
    const notes = page.locator("#shara2e7NotesInput");
    await notes.focus();
    const start = await rev();
    const said = await notes.inputValue();
    await page.keyboard.press("Control+End");
    await page.keyboard.type(" and more");
    await page.waitForFunction(
      was => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) > was, start);
    assert.ok(await notes.evaluate(el => el === document.activeElement));
    await page.locator("#shara2e7Undo:enabled").click();
    await page.waitForFunction(
      want => (document.querySelector("#shara2e7NotesInput") as HTMLTextAreaElement).value === want, said);

    // The show starts with what is still being typed.
    await notes.fill("said last");
    const [popup] = await Promise.all([context.waitForEvent("page"), page.locator("#shara2e7PresentBtn").click()]);
    await page.locator("#presenterNotes").getByText("said last").waitFor();
    await popup.close();
  });

  test(name + " text typed in a shape narrower than a letter is seen, at either edge of the slide", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    // The first shape of each deck is a thin bar: at the right edge, then at the left one.
    for (const [file, words] of [["مرافئ.pptx", "نص"], ["Tideline.pptx", "bar"]] as const) {
      const { context, page, errors } = await openApp(browser, origin);
      await page.locator("#fileInput").setInputFiles({
        name: file,
        mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        buffer: readFileSync(new URL("./fixtures/desktop/" + file, import.meta.url)),
      });
      await page.locator("#shara2e7BeginEdit").click();
      await page.locator('#shara2e7Editor[data-deck-editing="true"]').waitFor();
      if (!(await page.locator("#slideObjects[open]").count())) {
        await page.locator("#slideObjectsTitle").press("Enter");
      }
      const bar = page.locator("#shara2e7ShapeList button").first();
      await bar.click();
      await page.locator("#shara2e7EditText:enabled").waitFor();
      const box = (await page.locator("#shara2e7SelectionOverlay").boundingBox())!;
      assert.ok(box.width < 20, `the bar is ${box.width} wide`);
      await page.locator("#pdfViewport").focus();
      await page.keyboard.press("F2");
      // Only now the field has the place and size the engine gave it.
      await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
      await page.locator("#sceneText:focus").waitFor();
      await page.keyboard.type(words);
      const seen = await page.locator("#sceneText").evaluate((el: HTMLTextAreaElement) => {
        const at = el.getBoundingClientRect();
        const slide = document.querySelector("#engineCanvas")!.getBoundingClientRect();
        return {
          text: el.value,
          letters: at.width / parseFloat(getComputedStyle(el).fontSize),
          left: at.left - slide.left,
          right: slide.right - at.right,
          cut: el.scrollWidth - el.clientWidth,
        };
      });
      assert.equal(seen.text, words);
      assert.ok(seen.letters > 4, `room for ${seen.letters} letters`);
      assert.ok(seen.left > -2 && seen.right > -2, `on the slide: ${JSON.stringify(seen)}`);
      assert.ok(seen.cut <= 1, "nothing of it is cut");
      await bar.getByText(words, { exact: true }).waitFor();
      await page.keyboard.press("Escape");
      await page.locator("#sceneText").waitFor({ state: "hidden" });
      assert.deepEqual(errors, []);
      await context.close();
    }
  });

  test(name + " a deck closed right after typing asks, and keeps or drops the text as told", async t => {
    const { page, errors, load } = await openNotes(t);
    await closingAsksAboutTypedText(page, load);
    assert.deepEqual(errors, []);
  });

  test(name + " a deck saved after Stay, while its text was on its way, is not marked unsaved", async t => {
    const { page, errors, load } = await openNotes(t);
    await slowTextIsSavedAfterStay(page, load, false);
    await page.keyboard.press("Escape");
    await slowTextIsSavedAfterStay(page, load, true);
    assert.deepEqual(errors, []);
  });

  test(name + " text whose worker breaks before it is confirmed is sent again and saved with the deck", async t => {
    const { page, errors, load } = await openNotes(t);
    await typedTextOutlivesAFault(page, load, "#shara2e7ShapeList button");
    assert.deepEqual(errors, []);
  });

  /** A second box on the first slide, below the title, so that both can be pressed. */
  async function addSecondBox(page: Page) {
    const box = "#shara2e7SelectionOverlay";
    await page.locator("#shara2e7AddShape").click();
    await page.locator("#shara2e7ShapeList button").nth(1).click();
    await page.locator('#shara2e7ShapeList li:nth-child(2) button[aria-pressed="true"]').waitFor();
    await page.locator(box).waitFor();
    const canvas = await wholePage(page);
    const at = (await page.locator(box).boundingBox())!;
    const rev = await num(page, "#shara2e7Editor", "data-deck-rev");
    await dragBy(page, box, 0, canvas.y + canvas.height * 0.7 - at.y - at.height / 2);
    await page.waitForFunction(
      was => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) > was, rev);
  }

  test(name + " a word composed in a shape while another one is pressed stays in its own text", async t => {
    const { page, errors } = await openNotes(t);
    await addSecondBox(page);
    await aWordFinishedLateStaysInItsText(page, "#shara2e7ShapeList button", "#shara2e7SelectionOverlay");
    assert.deepEqual(errors, []);
  });

  test(name + " text the deck cannot take stays, with its shape, until it is shortened or dropped", async t => {
    const { page, errors } = await openNotes(t);
    await addSecondBox(page);
    const shape = (i: number) => page.locator("#shara2e7ShapeList button").nth(i);
    const chosen = (i: number) =>
      page.locator(`#shara2e7ShapeList li:nth-child(${i + 1}) button[aria-pressed="true"]`).waitFor();
    const text = page.locator("#sceneText");
    const names = () => page.locator("#shara2e7ShapeList bdi").allTextContents();
    let before = await names();
    const long = Array.from({ length: 600 }, (_, i) => "line " + i).join("\n");
    const refusal = page.getByText(/could not take this text/).first();
    const frames = () => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    let downloads = 0;
    page.on("download", () => downloads++);

    // The deck answers while text is typed in another shape. The refusal is said at once,
    // but the caret stays, and every letter is in the text it was typed in.
    await shape(0).click();
    await chosen(0);
    await openText(page);
    const answer = await holdWorker(page);
    await text.fill(long);
    await shape(1).click();
    await chosen(1);
    await openText(page);
    const other = await text.inputValue();
    await page.keyboard.type("ab");
    const answered = answer();
    await page.keyboard.type("cdefgh");
    await answered;
    await refusal.waitFor({ state: "attached" });
    await page.keyboard.type(" ijk");
    await chosen(1);
    assert.equal(await text.inputValue(), other + "abcdefgh ijk");
    await page.locator("#sceneText:focus").waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await page.waitForFunction(
      want => document.querySelectorAll("#shara2e7ShapeList bdi")[1]?.textContent === want, other + "abcdefgh ijk");
    assert.equal((await names())[0], before[0], "nothing of the refused text reached the deck");
    before = await names();
    // No file is written without the refused text.
    await page.keyboard.press("ControlOrMeta+s");
    await frames();
    assert.equal(await text.inputValue(), other + "abcdefgh ijk");
    // The caret leaves, and the refused text is there again.
    await page.keyboard.press("Escape");
    await chosen(0);
    await text.waitFor();
    assert.equal(await text.inputValue(), long);
    await page.locator("#btnSaveTop").click();
    await frames();
    assert.equal(downloads, 0, "saving waits for the refused text");
    await page.locator("#shara2e7Undo:enabled").click();
    await text.waitFor({ state: "hidden" });
    assert.deepEqual(await names(), before);

    // Another shape is chosen before the deck has answered.
    await shape(0).click();
    await chosen(0);
    await openText(page);
    const release = await holdWorker(page);
    await text.fill(long);
    await shape(1).click();
    await chosen(1);
    await release();
    await chosen(0);
    await text.waitFor();
    assert.equal(await text.inputValue(), long);
    await refusal.waitFor({ state: "attached" });
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    // It stays chosen, and in sight, whatever is pressed.
    await shape(1).click();
    await frames();
    await chosen(0);
    assert.equal(await text.inputValue(), long);
    assert.ok(await text.isVisible());
    assert.deepEqual(await names(), before, "nothing of it reached the deck");

    // Undo drops it, and only it.
    await page.locator("#shara2e7Undo:enabled").click();
    await text.waitFor({ state: "hidden" });
    await shape(1).click();
    await chosen(1);
    assert.deepEqual(await names(), before);

    // Shortened, it is taken.
    await shape(0).click();
    await chosen(0);
    await openText(page);
    await text.fill(long);
    await text.fill("short");
    await shape(0).getByText("short", { exact: true }).waitFor();
    await page.keyboard.press("Escape");
    await text.waitFor({ state: "hidden" });
    await shape(1).click();
    await chosen(1);
    assert.deepEqual(await names(), ["short", before[1]]);
    assert.deepEqual(errors, []);
  });

  test(name + " a refused text that comes back to its shape is not changed by keys meant for another one", async t => {
    const { page, errors } = await openNotes(t);
    await addSecondBox(page);
    await page.locator("#shara2e7AddShape").click();
    await page.locator("#shara2e7ShapeList button").nth(2).waitFor();
    await keysLeaveAReturnedTextAlone(page, {
      list: "#shara2e7ShapeList button",
      box: "#shara2e7SelectionOverlay",
      at: ["data-shape-x", "data-shape-y"],
      remove: "#shara2e7DeleteShape",
      tooMuch: first => [first, ...Array.from({ length: 600 }, (_, i) => "line " + i)].join("\n"),
    });
    assert.deepEqual(errors, []);
  });

  test(name + " the frame of a shape moves, resizes and turns it while its text is typed, in both languages", async t => {
    const { page, errors } = await openNotes(t);
    await theFrameMovesTheShapeWhileTyping(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " typed text stays in sight on a slide when the engine is late, in both languages", async t => {
    const { page, errors } = await openNotes(t, fittedPptx);
    await aTextEnteredAgainIsNotShownWhereItWas(page, SCENE);
    await typedTextStaysWhenTheEngineIsLate(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " the slide keeps its size and place after typing: Escape, Save, a click, another window, zoom", async t => {
    const { page, errors } = await openNotes(t, fittedPptx);
    await page.setViewportSize({ width: 1440, height: 900 });
    await thePictureKeepsItsSize(page, SCENE, [0.75, 0.9], () => slideOnScreen(page));
    assert.deepEqual(errors, []);
  });

  test(name + " a slide is drawn in the pixels it covers: dense screens, the audience's screen, and back", async t => {
    const { page, context, errors } = await openNotes(t, fittedPptx);
    await page.setViewportSize({ width: 1440, height: 900 });
    const dense = (on: Page, ratio: number) => on.evaluate(value => {
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, value });
      window.dispatchEvent(new Event("resize"));
    }, ratio);
    const drawn = (on: Page, sel: string, [w, h]: number[]) => on.waitForFunction(([sel, w, h]) => {
      const canvas = document.querySelector<HTMLCanvasElement>(sel as string);
      return canvas?.width === w && canvas?.height === h;
    }, [sel, w!, h!] as const);
    // From a letter in the field to the slide drawn again.
    await page.evaluate(() => {
      const state = Object.assign(window as unknown as { __typed: number; __took: number[] }, { __typed: 0, __took: [] });
      window.addEventListener("input", () => { state.__typed = performance.now(); }, true);
      new MutationObserver(() => {
        if (state.__typed) state.__took.push(Math.round(performance.now() - state.__typed));
        state.__typed = 0;
      }).observe(document.querySelector("#engineCanvas")!, { attributes: true, attributeFilter: ["width"] });
    });
    const sizes: number[] = [];
    for (const ratio of [1, 1.5, 2, 3]) {
      await dense(page, ratio);
      const want = await slideOnScreen(page);
      await drawn(page, "#engineCanvas", want);
      sizes.push(want[0]!);
      await openText(page);
      await page.evaluate(() => { (window as unknown as { __took: number[] }).__took = []; });
      for (let n = 1; n <= 8; n += 1) {
        await page.keyboard.type("a");
        await page.waitForFunction(n => (window as unknown as { __took: number[] }).__took.length >= n, n);
      }
      await page.keyboard.press("Escape");
      const took = await page.evaluate(() => (window as unknown as { __took: number[] }).__took);
      console.log(`${name}: slide of ${want.join(" by ")} (${(want[0]! * want[1]! * 4 / 1e6).toFixed(1)} MB a copy), ms from a letter to the slide: ${took.join(", ")}`);
    }
    assert.ok(sizes[0]! < sizes[1]! && sizes[1]! < sizes[2]!, sizes.join(", "));
    assert.equal(sizes[3], 2048, "the most the worker draws");
    // What is still on its way after the last letter and Escape is drawn first.
    await page.locator(".scene-text:not([hidden])").waitFor({ state: "detached" });
    /** Resize the window all the time for so long. Every slide drawn meanwhile and in the second
     * after that: when, and how wide. */
    const resizeFor = (ms: number, edit: boolean) => page.evaluate(async ([ms, edit]) => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const wait = (ms: number) => new Promise(done => setTimeout(done, ms));
      const draws: Array<{ at: number; width: number }> = [];
      let start = performance.now();
      const watch = new MutationObserver(() => {
        draws.push({ at: Math.round(performance.now() - start), width: canvas.width });
      });
      watch.observe(canvas, { attributes: true, attributeFilter: ["width"] });
      // Nothing was drawn for a while: all that was asked for before is there.
      for (let seen = -1; seen !== draws.length;) {
        seen = draws.length;
        await wait(600);
      }
      draws.length = 0;
      const before = canvas.width;
      let breaks = 0, last = start = performance.now();
      for (let n = 0; performance.now() - start < ms; n += 1) {
        Object.defineProperty(window, "devicePixelRatio", { configurable: true, value: 1.1 + (n % 20) / 50 });
        window.dispatchEvent(new Event("resize"));
        if (edit && n === 3) document.querySelector<HTMLButtonElement>("#shara2e7AddShape")!.click();
        await wait(40);
        // A slow computer can make a pause of its own, and the slide may use it.
        if (performance.now() - last >= 140) breaks += 1;
        last = performance.now();
      }
      const took = Math.round(last - start);
      await wait(1_000);
      watch.disconnect();
      return { draws, breaks, before, took };
    }, [ms, edit] as const);
    const tell = (seen: unknown) => JSON.stringify(seen);
    // While a window is being resized the slide waits, and is drawn once when that is over.
    const short = await resizeFor(600, false);
    assert.ok(short.draws.length >= 1 && short.draws.length <= 1 + short.breaks,
      `drawn ${short.draws.length} times, with ${short.breaks} breaks: ${tell(short)}`);
    // An edit meanwhile is drawn, but in the size the slide has.
    await dense(page, 2);
    await drawn(page, "#engineCanvas", await slideOnScreen(page));
    const edited = await resizeFor(600, true);
    const resized = edited.draws.filter(draw => draw.width !== edited.before);
    assert.ok(edited.draws.length > resized.length, "the edit is drawn: " + tell(edited));
    assert.ok(resized.length >= 1 && resized.length <= 1 + edited.breaks, "one new size: " + tell(edited));
    // Resized for longer, the slide follows about once a second.
    await dense(page, 3);
    await drawn(page, "#engineCanvas", await slideOnScreen(page));
    const long = await resizeFor(2_500, false);
    const during = long.draws.filter(draw => draw.at < long.took).length;
    console.log(`${name}: slides drawn while resizing: ${tell(long)}`);
    assert.ok(during >= 1 && during <= Math.floor(long.took / 1_000) + long.breaks, tell(long));
    assert.ok(long.draws.length <= during + 1, tell(long));
    await dense(page, 1);
    const inEditor = await slideOnScreen(page);
    await drawn(page, "#engineCanvas", inEditor);

    const opened = context.waitForEvent("page");
    await page.locator("#shara2e7PresentBtn").click();
    const popup = await opened;
    await popup.locator('#audienceView[data-audience-connected="true"]:not([data-audience-frames="0"])').waitFor();
    // The audience's window is moved to a larger screen, then to a dense one.
    await popup.setViewportSize({ width: 1600, height: 900 });
    await drawn(popup, "#audienceCanvas", [1600, 900]);
    await popup.setViewportSize({ width: 1600, height: 1200 });
    await dense(popup, 1.25);
    await drawn(popup, "#audienceCanvas", [2000, 1125]);
    await dense(popup, 3);
    await drawn(popup, "#audienceCanvas", [2048, 1152]);
    // More pixels than the picture has: it fills the screen all the same.
    const on = await popup.locator("#audienceCanvas").evaluate(el => [el.clientWidth, el.clientHeight, getComputedStyle(el).objectFit]);
    assert.deepEqual(on, [1600, 1200, "contain"]);
    await page.bringToFront();
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7PresentBtn:focus").waitFor();
    await drawn(page, "#engineCanvas", await slideOnScreen(page));
    assert.deepEqual(errors, []);
  });

  test(name + " a shape dragged by its frame loses no letter: touch, input method, slow worker, one line", async t => {
    const { page, errors } = await openNotes(t);
    await page.locator("#shara2e7AddShape").click();
    await page.locator(SCENE.list).nth(1).waitFor();
    await theFrameLosesNoLetter(page, SCENE, 1);
    assert.deepEqual(errors, []);
  });

  test(name + " a right-click on the frame of a text neither ends the typing nor moves the shape", async t => {
    const { page, errors } = await openNotes(t);
    await theFrameTakesOnlyTheMainButton(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape beside or on top of the selected one is reached through its frame: mouse, finger, turned", async t => {
    const { page, errors } = await openNotes(t);
    await theFrameGivesWayToOtherShapes(page, SCENE, "#shara2e7AddShape");
    assert.deepEqual(errors, []);
  });

  test(name + " a text whose slide cannot be loaded is given up only with a yes, and once the file is there", async t => {
    const { page, errors } = await openNotes(t);
    const slides = page.locator("#shara2e7SlideList .slide-sorter-item");
    const text = page.locator("#sceneText");
    const first = page.locator("#shara2e7ShapeList button").first();
    const old = (await first.locator("bdi").textContent())!;
    const id = (await slides.nth(0).getAttribute("data-slide-id"))!;
    const frames = () => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    // From now on the worker is asked for a slide that does not exist instead of the first one.
    await page.evaluate(id => {
      const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
      const state = window as unknown as { __noSlide: boolean; __asked: number };
      state.__noSlide = true;
      state.__asked = 0;
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        const header = (args[0] as { header?: unknown } | undefined)?.header;
        // The envelope has 34 bytes. Then: a question about the scene, for one slide.
        if (state.__noSlide && header instanceof ArrayBuffer && header.byteLength === 44) {
          const view = new DataView(header);
          if (view.getUint8(34) === 40 && view.getUint8(35) === 5 && view.getBigUint64(36, true) === BigInt(id)) {
            view.setBigUint64(36, 0xffffffffn, true);
            state.__asked += 1;
          }
        }
        post.apply(this, args);
      } as typeof Worker.prototype.postMessage;
    }, id);
    // The editor remembers the slide it has seen last. The refusal has to come after the
    // third slide is here, or the text would go back into the remembered first one. Edits
    // are sent one by one: while the move is on its way the text waits, but not the
    // question for the third slide.
    const release = await holdWorker(page);
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await openText(page);
    await text.fill(["refused words", ...Array.from({ length: 600 }, (_, i) => "line " + i)].join("\n"));
    await slides.nth(2).locator(".slide-select-btn").click();
    // However long that took, the page has not given up the worker.
    assert.ok(await page.evaluate(() => (window as unknown as { __limits: number }).__limits) > 0, "the time limit is held too");
    await release();
    const seen = () => page.evaluate(() => ({
      asked: (window as unknown as { __asked: number }).__asked,
      typing: document.querySelector<HTMLTextAreaElement>("#sceneText")?.value.slice(0, 20),
      open: !document.querySelector(".scene-text")?.hasAttribute("hidden"),
      said: [...document.querySelectorAll('[role="status"], [role="alert"], [aria-live]')].map(el => el.textContent?.trim()).filter(Boolean),
    }));
    await page.waitForFunction(() => (window as unknown as { __asked: number }).__asked > 0).catch(async err => {
      throw new Error("the first slide was never asked for: " + JSON.stringify(await seen()), { cause: err });
    });
    await page.getByText(/refused words.*cannot be put back/).first().waitFor({ state: "attached" }).catch(async err => {
      throw new Error("the slide failed, but it was not said: " + JSON.stringify(await seen()), { cause: err });
    });
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });

    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    let answer = false;
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return answer ? dialog.accept() : dialog.dismiss();
    });
    // No: there is no file, and the text is still there.
    await page.locator("#btnSaveTop").click();
    await frames();
    assert.equal(asked.length, 1);
    assert.match(asked[0]!, /refused words.*Save without it\?/);
    assert.equal(downloads, 0);

    // Yes, but the file cannot be made: the text is not given up.
    answer = true;
    await page.evaluate(() => {
      const url = URL.createObjectURL;
      URL.createObjectURL = () => {
        URL.createObjectURL = url;
        throw new Error("no room");
      };
    });
    await page.locator("#btnSaveTop").click();
    await page.getByText(/Save failed/).first().waitFor({ state: "attached" });
    assert.equal(asked.length, 2);
    assert.equal(downloads, 0);
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });

    // Yes, and here is the file. After that nothing is left to ask about.
    for (const questions of [3, 3]) {
      await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      assert.equal(asked.length, questions);
    }
    // The slide can be loaded again, and has its old text.
    await page.evaluate(() => { (window as unknown as { __noSlide: boolean }).__noSlide = false; });
    await slides.nth(2).locator(".slide-select-btn").click();
    await slides.nth(0).locator(".slide-select-btn").click();
    await first.getByText(old, { exact: true }).waitFor();
    assert.ok(await text.isHidden());
    assert.deepEqual(errors, []);
  });

  test(name + " a text box on a card is moved by its frame and the card stays: mouse, finger, typing, turned", async t => {
    const { page, errors } = await openNotes(t);
    await theFrameHoldsATextOnACard(page, SCENE, "#shara2e7AddShape");
    assert.deepEqual(errors, []);
  });

  test(name + " a refused text moves with its shape", async t => {
    const { page, errors } = await openNotes(t);
    await aRefusedTextMovesWithItsShape(page, SCENE, Array.from({ length: 600 }, (_, i) => "line " + i).join("\n"));
    assert.deepEqual(errors, []);
  });

  test(name + " an edited deck asks before it is closed or replaced; a key on a selected shape types its text", async t => {
    const { page, open } = await openNotes(t);
    const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
    const stay = dialog.getByRole("button", { name: "Stay on current file", exact: true });
    const text = page.locator("#sceneText");
    // A key pressed on the slide with a shape selected starts its text, as in PowerPoint.
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("7");
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), "7");
    await page.keyboard.type("ب");
    assert.equal(await text.inputValue(), "7ب");
    // Typed text counts as an edit, sent or not.
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor();
    await stay.click();
    await dialog.waitFor({ state: "hidden" });
    await page.locator(open).waitFor();

    // An edit made with a button.
    await page.locator("#shara2e7AddSlide").click();
    const edited = '#shara2e7Editor[data-deck-slides="4"]';
    await page.locator(edited).waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    // Opening another file asks first and keeps the edited deck when told to.
    await page.locator("#fileInput").setInputFiles({
      name: "notes.pptx",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      buffer: notesPptx,
    });
    await dialog.waitFor();
    await stay.click();
    await dialog.waitFor({ state: "hidden" });
    assert.equal(await page.locator(edited).count(), 1);
    // Closing asks too.
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor();
    await stay.click();
    await page.locator(edited).waitFor();

    // Saved as a presentation, it closes without asking.
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
    await page.locator("#btnCloseDoc").click();
    await page.locator("#btnOpenTop:focus").waitFor();
  });

  test(name + " Ctrl resizes a shape from its centre on the slide", async t => {
    const { page } = await openNotes(t);
    const box = "#shara2e7SelectionOverlay";
    await page.locator(box).waitFor();
    const read = async () => Promise.all(["x", "y", "w", "h"].map(k => num(page, box, "data-shape-" + k)));
    const [x, y, w, h] = await read();
    await dragBy(page, "#shara2e7ResizeHandle-e", 30, 0, { keys: ["Control"] });
    await page.waitForFunction(
      ([sel, before]) => Number(document.querySelector(sel as string)?.getAttribute("data-shape-w")) > (before as number) + 10,
      [box, w] as const,
    );
    const [x2, y2, w2, h2] = await read();
    assert.ok(x2 < x, "the left edge moves out too");
    assert.ok(Math.abs(x2 + w2 / 2 - (x + w / 2)) <= 2, `the centre stays: ${x + w / 2} then ${x2 + w2 / 2}`);
    assert.deepEqual([y2, h2], [y, h]);
  });

  /** Where the point (x, y) of a slide 960 wide is on the screen. */
  async function onSlide(page: Page, x: number, y: number): Promise<[number, number]> {
    const at = await wholePage(page);
    return [at.x + x * at.width / 960, at.y + y * at.width / 960];
  }

  test(name + " a connector is chosen at its line, and what lies under its box stays in reach", async t => {
    const { page, errors } = await openNotes(t, macrosPptx);
    const { box } = SCENE;
    for (const [x, y, w] of [[680, 460, 160], [300, 458, 800], [620, 480, 160], [680, 392, 800]] as const) {
      await page.mouse.click(...await onSlide(page, x, y));
      await waitNum(page, box, "data-shape-w", w);
    }
    // Far from the line, in its box, there is nothing: neither taken nor moved.
    const before = await num(page, box, "data-shape-x");
    const [x, y] = await onSlide(page, 200, 380);
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 60, y - 40, { steps: 5 });
    await page.mouse.up();
    await page.locator("#shara2e7ShapeList button").nth(5).click();
    await waitNum(page, box, "data-shape-w", 800);
    assert.equal(await num(page, box, "data-shape-x"), before);
    assert.deepEqual(errors, []);
  });

  test(name + " text at the bottom, sideways, upside down and in a growing box is typed where it is drawn", async t => {
    const { page, errors } = await openNotes(t, macrosPptx);
    const { list, box } = SCENE;
    const choose = async (i: number) => {
      await page.locator(list).nth(i).click();
      await page.waitForFunction(([sel, i]) =>
        document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true", [list, i] as const);
      await openText(page);
      await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
    };
    const read = () => page.evaluate(sel => {
      const rect = (el: Element) => {
        const { left, top, right, bottom, width, height } = el.getBoundingClientRect();
        return { left, top, right, bottom, width, height };
      };
      return {
        text: rect(document.querySelector("#sceneText")!),
        field: rect(document.querySelector(".scene-text")!),
        shape: rect(document.querySelector(sel)!),
        handles: [...document.querySelectorAll(sel + " .scene-resize-handle")].map(rect),
      };
    }, box);
    const middle = (r: { left: number; right: number; top: number; bottom: number }) =>
      [(r.left + r.right) / 2, (r.top + r.bottom) / 2] as const;

    await choose(1);
    const low = await read();
    assert.ok(low.text.top > middle(low.shape)[1], "at the bottom: " + JSON.stringify(low));
    assert.ok(Math.abs(low.shape.bottom - low.text.bottom) < 14, "at the bottom: " + JSON.stringify(low));
    await page.keyboard.press("Escape");

    await choose(2);
    const side = await read();
    assert.ok(side.text.height > side.text.width * 2, "sideways: " + JSON.stringify(side));
    for (const [i, at] of middle(side.field).entries()) {
      assert.ok(Math.abs(at - middle(side.shape)[i]!) < 3, "over its shape: " + JSON.stringify(side));
    }
    // Turned to the right, a text begins at the right side of its shape.
    assert.ok(middle(side.text)[0] > middle(side.shape)[0], "sideways: " + JSON.stringify(side));
    await page.keyboard.press("Escape");

    await choose(3);
    const down = await read();
    assert.ok(middle(down.text)[1] > middle(down.shape)[1], "upside down: " + JSON.stringify(down));
    await page.keyboard.press("Escape");

    // The outline and the field follow the box while it grows, and no handle is on a letter.
    await choose(0);
    const small = await read();
    const height = await num(page, box, "data-shape-h");
    await page.keyboard.press("End");
    for (const word of ["one", "two", "three"]) {
      await page.keyboard.press("Enter");
      await page.keyboard.type(word);
    }
    await page.waitForFunction(
      ([sel, was]) => Number(document.querySelector(sel as string)?.getAttribute("data-shape-h")) > (was as number) + 60,
      [box, height] as const);
    await page.waitForFunction(sel => {
      const field = document.querySelector(".scene-text")!.getBoundingClientRect();
      const shape = document.querySelector(sel)!.getBoundingClientRect();
      return Math.abs(field.height - shape.height) < 4 && Math.abs(field.top - shape.top) < 4;
    }, box);
    assert.ok(await page.locator("#sceneText:focus").count(), "it is still being typed");
    const tall = await read();
    assert.ok(tall.shape.height > small.shape.height + 30, JSON.stringify([small.shape, tall.shape]));
    assert.equal(tall.handles.length, 8);
    for (const handle of tall.handles) {
      // Browsers round these: Firefox puts a handle 0.00002 pixels into the box it touches.
      const { left, top, right, bottom } = handle;
      const { shape } = tall;
      assert.ok(
        right <= shape.left + 0.01 || left >= shape.right - 0.01 || bottom <= shape.top + 0.01 || top >= shape.bottom - 0.01,
        "a handle covers the text: " + JSON.stringify([handle, shape]));
    }
    await page.keyboard.press("Escape");
    await page.locator("#shara2e7Undo:enabled").click();
    await waitNum(page, box, "data-shape-h", height);
    assert.deepEqual(errors, []);
  });

  test(name + " a deck that loses its macros is saved only after a yes, asked once, in both languages", async t => {
    const { page, errors, load } = await openNotes(t);
    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    let answer = false;
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return answer ? dialog.accept() : dialog.dismiss();
    });
    // notes.pptx loses nothing, and nothing is asked.
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.deepEqual(asked, []);
    await closeDoc(page);
    await load(macrosPptx);
    const save = async () => {
      const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      return readDownload(file);
    };
    // Nothing was changed: the file is written as it was, with its macros, and nothing is asked.
    assert.ok((await save()).equals(macrosPptx), "the same bytes");
    assert.deepEqual(asked, []);
    await typeOver(page, "an edit");
    await page.keyboard.press("Escape");
    downloads = 0;
    const no = async (word: RegExp) => {
      const count = asked.length;
      await Promise.all([page.waitForEvent("dialog"), page.locator("#btnSaveTop").click()]);
      assert.equal(asked.length, count + 1);
      assert.match(asked.at(-1)!, word);
    };
    await no(/• Macros/);
    await page.locator("#langToggle").click();
    await page.locator('html[lang="ar"]').waitFor();
    await no(/• وحدات الماكرو/);
    assert.equal(downloads, 0, "a no saves nothing");
    // The deck is still open and can be edited.
    await typeOver(page, "after the no");
    await page.keyboard.press("Escape");
    answer = true;
    const saved = await save();
    assert.equal(asked.length, 3);
    assert.ok(!saved.includes("vbaProject"), "the file is without the macros");
    // What was agreed to is not asked again, in no language, and another deck is asked about anew.
    await save();
    await page.locator("#langToggle").click();
    await page.locator('html[lang="en"]').waitFor();
    await save();
    assert.equal(asked.length, 3);
    await closeDoc(page);
    await load(macrosPptx);
    await typeOver(page, "another deck");
    await page.keyboard.press("Escape");
    await save();
    assert.equal(asked.length, 4);
    assert.deepEqual(errors, []);
  });

  test(name + " a slide that loses something new is asked about again, and never with an empty list", async t => {
    const { page, errors } = await openNotes(t, fieldsPptx);
    const asked: string[] = [];
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return dialog.accept();
    });
    const saved = async (questions: number, what: string) => {
      await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      assert.equal(asked.length, questions, what);
    };
    const write = async (i: number) => {
      await page.locator("#shara2e7ShapeList button").nth(i).click();
      await page.waitForFunction(i =>
        document.querySelectorAll("#shara2e7ShapeList button")[i]?.getAttribute("aria-pressed") === "true", i);
      await page.locator("#shara2e7EditText:enabled").waitFor();
      await typeOver(page, "12");
      await page.keyboard.press("Escape");
    };
    await saved(0, "nothing was changed");
    await write(0);
    await saved(1, "a slide number became text");
    await page.locator("#langToggle").click();
    await page.locator('html[lang="ar"]').waitFor();
    await saved(1, "agreed to in every language");
    await write(1);
    await saved(2, "the other one on the same slide");
    await page.locator("#shara2e7Undo:enabled").click();
    await saved(2, "taken back");
    await page.locator("#shara2e7ShapeList button").nth(1).click();
    await page.locator("#shara2e7DeleteShape:enabled").click();
    await page.waitForFunction(() => document.querySelectorAll("#shara2e7ShapeList button").length === 1);
    await saved(2, "deleted");
    for (const question of asked) assert.match(question, /•/, "it says what is lost");
    assert.deepEqual(errors, []);
  });

  test(name + " a deck edited while a save asks what it loses is not saved without the question", async t => {
    const { page, errors, load } = await openNotes(t, fieldsPptx);
    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return dialog.accept();
    });
    const save = async () => {
      await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
    };
    const number = /• .*slide 1/;
    for (const [deck, lines] of [[fieldsPptx, [number]], [macrosFieldsPptx, [/• Macros/, number]]] as const) {
      if (deck !== fieldsPptx) {
        await closeDoc(page);
        await load(deck);
      }
      asked.length = 0;
      // This edit loses nothing and stays, so the deck is not the opened file after Undo:
      // that one would be written at once, without asking the worker.
      await page.locator("#pdfViewport").focus();
      await page.keyboard.press("ArrowRight");
      await page.locator("#shara2e7Undo:enabled").waitFor();
      await typeOver(page, "12");
      await page.keyboard.press("Escape");
      await page.locator("#shara2e7Undo:enabled").click();
      await page.locator("#shara2e7Redo:enabled").waitFor();
      downloads = 0;
      // Save, then the slide number is text again before the worker answers.
      const release = await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#shara2e7Redo:enabled").click();
      assert.deepEqual(asked, []);
      assert.equal(downloads, 0, "the save waits for the worker");
      const [file] = await Promise.all([page.waitForEvent("download"), release()]);
      assert.equal(asked.length, 1, "asked once, before the file is written");
      for (const line of lines) assert.match(asked[0]!, line);
      assert.ok(!(await readDownload(file)).includes("vbaProject"));
      await save();
      assert.equal(asked.length, 1, "agreed to");
      assert.equal(downloads, 2, "one file for each save");
    }
    // The same without a hurry: all that is lost is in one question.
    await closeDoc(page);
    await load(macrosFieldsPptx);
    asked.length = 0;
    await typeOver(page, "12");
    await page.keyboard.press("Escape");
    await save();
    assert.equal(asked.length, 1);
    assert.match(asked[0]!, /• Macros/);
    assert.match(asked[0]!, number);
    assert.deepEqual(errors, []);
  });

  test(name + " bold text on a slide has more ink than regular text, in Latin and Arabic", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await boldHasMoreInk(page, SCENE.list, SCENE.box);
    // The field uses the same bold font, not a made-up one.
    await page.locator(SCENE.list).nth(1).click();
    await openText(page);
    await page.waitForFunction(() => ["400", "700", "400 700"].every(weight =>
      [...document.fonts].some(f => f.family.includes("Maktab") && f.status === "loaded" && f.weight.replace("normal", "400").replace(/^bold$/, "700") === weight)));
    assert.deepEqual(errors, []);
  });

  test(name + " a bold font that does not arrive leaves a deck with regular letters, and the next one has it", async t => {
    let arrive = () => {};
    const { page, errors, load } = await openNotes(t, boldPptx, new Promise<void>(done => { arrive = done; }));
    t.after(() => arrive());
    const [latin, latinBold] = await inkOfFour(page, SCENE.list, SCENE.box);
    assert.ok(Math.abs(latinBold - latin) < latin * 0.05, "regular letters: " + [latin, latinBold]);

    const late = page.waitForResponse(res => res.url().includes("/assets/pack-weights.") && res.ok());
    arrive();
    await (await late).finished();
    await closeDoc(page);
    await load(boldPptx);
    await boldHasMoreInk(page, SCENE.list, SCENE.box);
    assert.deepEqual(errors, []);
  });

  /** How far the upper half of the letters of the selected shape lies to the right of the
   * lower half, in pixels of the page the engine drew, and how much ink there is. */
  async function lean(page: Page) {
    return page.evaluate(sel => {
      const canvas = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const [on, at] = [canvas.getBoundingClientRect(), document.querySelector(sel)!.getBoundingClientRect()];
      const [kx, ky] = [canvas.width / on.width, canvas.height / on.height];
      const [w, h] = [Math.round((at.width - 12) * kx), Math.round((at.height - 12) * ky)];
      const { data } = canvas.getContext("2d")!.getImageData(
        Math.round((at.x - on.x + 6) * kx), Math.round((at.y - on.y + 6) * ky), w, h);
      const rows = Array.from({ length: h }, (_, y) => {
        let [ink, sum] = [0, 0];
        for (let x = 0; x < w; x += 1) {
          const dark = Math.abs(data[(y * w + x) * 4 + 1]! - data[1]!);
          if (dark > 40) [ink, sum] = [ink + dark, sum + dark * x];
        }
        return { ink, sum };
      }).filter(row => row.ink > 0);
      const middle = (part: typeof rows) =>
        part.reduce((all, row) => all + row.sum, 0) / part.reduce((all, row) => all + row.ink, 0);
      const half = Math.floor(rows.length / 2);
      return {
        lean: middle(rows.slice(0, half)) - middle(rows.slice(half)),
        ink: rows.reduce((all, row) => all + row.ink, 0),
      };
    }, SCENE.box);
  }

  test(name + " the look of a shape: each choice is seen, is one undo step and is saved, in both languages", async t => {
    const { page, errors, load } = await openNotes(t, boldPptx);
    const rev = () => num(page, "#shara2e7Editor", "data-deck-rev");
    const moved = (was: number) => page.waitForFunction(
      was => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) === was + 1, was);
    const holds = (id: string, attr: string, want: string) => page.waitForFunction(
      ([id, attr, want]) => {
        const el = document.getElementById(id!) as HTMLInputElement | null;
        return (attr === "value" ? el?.value : el?.getAttribute(attr!)) === want;
      }, [id, attr, want] as const).catch(async (error: Error) => {
        // What the controls hold instead.
        const seen = await page.evaluate(() => [...document.querySelectorAll("#shapeTextGroup [id], #shapeLook [id]")].map(el =>
          [el.id, (el as HTMLInputElement).value, el.getAttribute("aria-pressed"), el.hasAttribute("disabled")].join(" ")));
        throw new Error(`${id} is not ${want}: ${error.message}\n${seen.join("\n")}`);
      });
    const type = async (id: string, text: string) => {
      await page.locator("#" + id).click();
      await page.keyboard.press("Control+a");
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    };
    const press = (id: string) => page.locator("#" + id).click();
    const paint = async (id: string, color: string) => {
      await page.locator("#" + id).fill(color);
      await page.locator("#" + id).dispatchEvent("change");
    };

    await holds("shapeSize", "value", "32");
    // The fonts of the theme, by their names, as the desktop app shows them.
    await holds("shapeFont", "value", "DejaVu Sans");
    await holds("shapeArabicFont", "value", "Amiri");
    await holds("shapeFill", "value", "#eef2ff");
    await holds("shapeBold", "aria-pressed", "false");
    await holds("shapeAlignCenter", "aria-pressed", "true");
    assert.ok(await page.locator("#shapeNoOutline").isDisabled());

    // [what it does, where it shows, before, after]
    type Choice = [() => Promise<unknown>, string, string, string, string];
    const choices: Choice[] = [
      [() => page.locator("#shapeFont").selectOption("Arial"), "shapeFont", "value", "DejaVu Sans", "Arial"],
      [() => page.locator("#shapeArabicFont").selectOption("Sakkal Majalla"), "shapeArabicFont", "value", "Amiri", "Sakkal Majalla"],
      [() => type("shapeSize", "٤٠"), "shapeSize", "value", "32", "40"],
      [() => press("shapeSizeLarger"), "shapeSize", "value", "40", "42"],
      [() => press("shapeSizeSmaller"), "shapeSize", "value", "42", "40"],
      [() => press("shapeBold"), "shapeBold", "aria-pressed", "false", "true"],
      [() => press("shapeItalic"), "shapeItalic", "aria-pressed", "false", "true"],
      [() => press("shapeUnderline"), "shapeUnderline", "aria-pressed", "false", "true"],
      [() => paint("shapeTextColor", "#a00020"), "shapeTextColor", "value", "", "#a00020"],
      [() => press("shapeAlignRight"), "shapeAlignRight", "aria-pressed", "false", "true"],
      [() => paint("shapeFill", "#fff0c0"), "shapeFill", "value", "#eef2ff", "#fff0c0"],
      [() => paint("shapeOutline", "#0050c0"), "shapeOutline", "value", "#1c2026", "#0050c0"],
      [() => type("shapeLineWidth", "٢٫٢٥"), "shapeLineWidth", "value", "1.13", "2.25"],
    ];
    choices[8]![3] = await page.locator("#shapeTextColor").inputValue();
    for (const [choose, id, attr, before, after] of choices) {
      await holds(id, attr, before);
      const was = await rev();
      await choose();
      await holds(id, attr, after);
      await moved(was);
      // One Undo takes it back, and one Redo brings it again.
      await page.locator("#shara2e7Undo:enabled").click();
      await holds(id, attr, before);
      await moved(was + 1);
      await page.locator("#shara2e7Redo:enabled").click();
      await holds(id, attr, after);
      await moved(was + 2);
    }

    // A value that means nothing is refused in words, and changes nothing.
    const was = await rev();
    await type("shapeSize", "large");
    await holds("shapeSize", "value", "40");
    await page.getByText("Type a text size from 4 to 400.").first().waitFor({ state: "attached" });
    // The keys of PowerPoint, on the slide.
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("Control+b");
    await holds("shapeBold", "aria-pressed", "false");
    await moved(was);
    await page.keyboard.press("Control+b");
    await holds("shapeBold", "aria-pressed", "true");
    await moved(was + 1);

    // A value typed for one shape stays with it when another one is pressed.
    await page.locator("#shapeSize").click();
    await page.keyboard.press("Control+a");
    await page.keyboard.type("44");
    await page.locator(SCENE.list).nth(1).click();
    await holds("shapeSize", "value", "32");
    await page.locator(SCENE.list).nth(0).click();
    await holds("shapeSize", "value", "44");

    // What is drawn here comes first, and what is only saved says so, in both languages.
    for (const lang of ["ar", "en"]) {
      await page.evaluate(() => document.documentElement.lang) === lang
        || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      await page.locator(`html[lang="${lang}"]`).waitFor();
      const [only, note] = lang === "ar" ? ["يُحفظ ولا يظهر", "يُحفظ خط Arial في الملف"] : ["saved, not shown", "Arial is saved in the file"];
      await page.locator("#shapeFontNote").getByText(note).waitFor();
      for (const [id, shown] of [["shapeFont", "Carlito"], ["shapeArabicFont", "Noto Naskh Arabic"]]) {
        const names = await page.locator(`#${id} option`).evaluateAll(all => all.map(el => el.textContent ?? ""));
        assert.ok(names[0]!.includes(shown) && names[0] !== shown, names[0]);
        assert.equal(names[1], shown);
        assert.ok(names.length > 9 && names.slice(2).every(name => name.includes(only!)), names.join());
      }
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      for (const id of ["shapeBold", "shapeItalic", "shapeUnderline", "shapeAlignLeft", "shapeNoFill", "shapeSizeLarger"]) {
        assert.ok(ids.includes(id), id);
      }
    }

    // Everything is inside its panel, on a wide and on a narrow screen, and works there.
    const outside = () => page.locator("#shapeLook").evaluate(form => {
      const box = form.getBoundingClientRect();
      return [...form.querySelectorAll("select, input, button")].filter(el => {
        const at = el.getBoundingClientRect();
        return at.left < box.left - 1 || at.right > box.right + 1 || at.width < 20;
      }).map(el => el.id);
    });
    assert.deepEqual(await outside(), []);
    await page.setViewportSize({ width: 390, height: 800 });
    assert.deepEqual(await outside(), []);
    await press("shapeAlignLeft");
    await holds("shapeAlignLeft", "aria-pressed", "true");
    await press("shapeUnderline");
    await holds("shapeUnderline", "aria-pressed", "false");
    await page.setViewportSize({ width: 1440, height: 1100 });

    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    await closeDoc(page);
    await load(saved);
    for (const [id, attr, want] of [
      ["shapeFont", "value", "Arial"], ["shapeArabicFont", "value", "Sakkal Majalla"], ["shapeSize", "value", "44"],
      ["shapeBold", "aria-pressed", "true"], ["shapeItalic", "aria-pressed", "true"],
      ["shapeUnderline", "aria-pressed", "false"], ["shapeTextColor", "value", "#a00020"],
      ["shapeAlignLeft", "aria-pressed", "true"], ["shapeFill", "value", "#fff0c0"],
      ["shapeOutline", "value", "#0050c0"], ["shapeLineWidth", "value", "2.25"],
    ] as const) await holds(id, attr, want);
    assert.deepEqual(errors, []);
  });

  /** What a control of the selected shape holds, once it does. */
  const shows = (page: Page, id: string, want: string) => page.waitForFunction(
    ([id, want]) => (document.getElementById(id!) as HTMLInputElement | null)?.value === want, [id, want] as const);
  const pressed = (page: Page, id: string, want: string) => page.waitForFunction(
    ([id, want]) => document.getElementById(id!)?.getAttribute("aria-pressed") === want, [id, want] as const);
  const deckRev = (page: Page) => num(page, "#shara2e7Editor", "data-deck-rev");
  const isRev = (page: Page, rev: number) => page.waitForFunction(
    rev => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) === rev, rev);

  test(name + " Ctrl+Z and Ctrl+Y undo and redo in a deck from every place but a field that is typed in or a show, in both languages", async t => {
    const { page, context, errors } = await openNotes(t, boldPptx);
    await theKeysUndoAndRedo(page, {
      undo: "shara2e7Undo", redo: "shara2e7Redo", area: "pageAreaSlide", remove: "#shara2e7DeleteShape",
      rev: () => deckRev(page), isRev: rev => isRev(page, rev),
      places: [SCENE.list, "#shara2e7SlideList .slide-select-btn", "#shara2e7AddShape", "#shapeFill", "#shapeSize", "#shapeFont"],
      size: "#shapeSize", typed: ["#shara2e7NotesInput"],
    });
    // In a show the keys are for the show.
    const shown = context.waitForEvent("page");
    await page.locator("#shara2e7PresentBtn").click();
    await (await shown).waitForLoadState("domcontentloaded");
    await page.locator('#presenterConsole[data-present-state="live"]').waitFor();
    await page.locator("#presenterConsole").focus();
    await pressStep(page, "Control+z", false);
    assert.deepEqual(errors, []);
  });

  test(name + " text in two sizes, a picture, a gradient and a pattern are named and changed without harm, in both languages", async t => {
    const { page, errors } = await openNotes(t, fillsPptx);
    const pick = async (i: number) => {
      await page.locator(SCENE.list).nth(i).click();
      await page.locator(`#shara2e7ShapeList li:nth-child(${i + 1}) button[aria-pressed="true"]`).waitFor();
    };
    const words = JSON.parse(readFileSync("crates/maktab-web/locales/en.json", "utf8"));
    const arabic = JSON.parse(readFileSync("crates/maktab-web/locales/ar.json", "utf8"));
    for (const [lang, say] of [["ar", arabic], ["en", words]] as const) {
      await page.evaluate(() => document.documentElement.lang) === lang
        || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      await page.locator(`html[lang="${lang}"]`).waitFor();
      for (const [i, key] of [[0, "shapeFillPicture"], [1, "shapeFillGradient"], [2, "shapeFillOther"], [4, "shapeNone"]] as const) {
        await pick(i);
        await page.locator("#shapeFillState").getByText(say[key], { exact: true }).waitFor();
      }
      // The shape with a thin outline is selected: both of its values can change.
      assert.equal(await page.locator("#shapeOutlineState").innerText(), "");
      assert.ok(await page.locator("#shapeOutline").isEnabled(), "a thin outline takes a color");
      assert.ok(await page.locator("#shapeLineWidth").isEnabled(), "and a width");
      await shows(page, "shapeLineWidth", "0.25");
      // One without an outline has no width to change.
      await pick(0);
      await shows(page, "shapeLineWidth", "");
      assert.ok(await page.locator("#shapeLineWidth").isDisabled());
    }

    // A color takes the place of the gradient, nothing takes the place of the picture, and
    // each is one undo step.
    for (const [i, key, act] of [
      [1, "shapeFillGradient", async () => {
        await page.locator("#shapeFill").fill("#10b981");
        await page.locator("#shapeFill").dispatchEvent("change");
        await shows(page, "shapeFill", "#10b981");
      }],
      [0, "shapeFillPicture", async () => {
        await page.locator("#shapeNoFill").click();
        await page.locator("#shapeFillState").getByText(words.shapeNone, { exact: true }).waitFor();
      }],
    ] as const) {
      await pick(i);
      await page.locator("#shapeFillState").getByText(words[key], { exact: true }).waitFor();
      const was = await deckRev(page);
      await act();
      await isRev(page, was + 1);
      await page.locator("#shara2e7Undo:enabled").click();
      await page.locator("#shapeFillState").getByText(words[key], { exact: true }).waitFor();
      await isRev(page, was + 2);
    }

    // A heading of 40 with text of 18: both get larger, and the small one never takes over.
    await pick(3);
    await shows(page, "shapeSize", "18+");
    await page.locator("#shapeSizeLarger").click();
    await shows(page, "shapeSize", "20+");
    await page.locator("#shapeSizeSmaller").click();
    await shows(page, "shapeSize", "18+");
    assert.deepEqual(errors, []);
  });

  // Chromium drops a download without a word when ten came in the second before it
  // (LocalFrame::ShouldThrottleDownload). No person saves that fast, but a test does.
  const saves = new WeakMap<Page, number[]>();
  const saveSoon = async (page: Page) => {
    const times = saves.get(page) ?? [];
    saves.set(page, times);
    const wait = (times.at(-10) ?? 0) + 1100 - Date.now();
    if (wait > 0) await page.waitForTimeout(wait);
    try {
      const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      return file;
    } catch (error) {
      const state = await page.evaluate(() => ({
        toast: document.querySelector("#toast")?.textContent, disabled: document.querySelector("#btnSaveTop")?.hasAttribute("disabled"),
        rev: document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev"),
        engine: document.querySelector("#enginePanel")?.getAttribute("data-engine-status"),
      }));
      throw new Error(`save ${times.length + 1} gave no file: ${JSON.stringify(state)}`, { cause: error });
    } finally {
      times.push(Date.now());
    }
  };

  /** The outline of the object `named` in the first slide of the file a save writes. */
  async function savedOutline(page: Page, named: string): Promise<string> {
    const file = await saveSoon(page);
    const xml = unzip(await readDownload(file)).get("ppt/slides/slide1.xml")!.toString();
    const at = xml.indexOf(`name="${named}"`);
    assert.ok(at > 0, named);
    return xml.slice(at).split(/<\/p:(?:sp|cxnSp)>/)[0]!.match(/<a:ln(?: [^>]*?)?(?:\/>|>[^]*?<\/a:ln>)/)?.[0] ?? "";
  }
  const pickShape = async (page: Page, i: number) => {
    await page.locator(SCENE.list).nth(i).click();
    await page.locator(`#shara2e7ShapeList li:nth-child(${i + 1}) button[aria-pressed="true"]`).waitFor();
  };
  const inLanguage = async (page: Page, lang: "ar" | "en") => {
    await page.evaluate(() => document.documentElement.lang) === lang
      || await page.locator(`#langToggle[data-lang="${lang}"]`).click();
    await page.locator(`html[lang="${lang}"]`).waitFor();
    return JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>;
  };
  const typeWidth = async (page: Page, text: string) => {
    await page.locator("#shapeLineWidth").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  };
  const paintOutline = async (page: Page, color: string) => {
    await page.locator("#shapeOutline").fill(color);
    await page.locator("#shapeOutline").dispatchEvent("change");
  };

  test(name + " a new width or a new color of an outline keeps everything else of it in the saved file, in both languages", async t => {
    const { page, errors } = await openNotes(t, fillsPptx);
    for (const [lang, typed] of [["ar", "٤٫٥"], ["en", "4.5"]] as const) {
      const say = await inLanguage(page, lang);
      assert.equal(await page.locator("#shapeLineWidthLabel").innerText(), say.shapeLineWidth);
      // [which, its name in the file, its width as shown and as saved]
      for (const [i, named, shown, width] of [[4, "None", "0.25", "3175"], [3, "Plain", "3", "38100"]] as const) {
        await pickShape(page, i);
        await shows(page, "shapeLineWidth", shown);
        const was = await savedOutline(page, named);
        assert.ok(was.includes(`w="${width}"`) && was.includes('schemeClr val="accent1"') && was.includes("prstDash"), was);
        for (const [change, id, before, after, wanted] of [
          [() => typeWidth(page, typed), "shapeLineWidth", shown, "4.5", was.replace(`w="${width}"`, 'w="57150"')],
          [() => paintOutline(page, "#c80028"), "shapeOutline", "#2563eb", "#c80028",
            was.replace('schemeClr val="accent1"', 'srgbClr val="C80028"')],
        ] as const) {
          assert.notEqual(wanted, was);
          await shows(page, id, before);
          const rev = await deckRev(page);
          await change();
          await isRev(page, rev + 1);
          await shows(page, id, after);
          assert.equal(await savedOutline(page, named), wanted);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 2);
          await shows(page, id, before);
          assert.equal(await savedOutline(page, named), was);
          await page.locator("#shara2e7Redo:enabled").click();
          await isRev(page, rev + 3);
          await shows(page, id, after);
          assert.equal(await savedOutline(page, named), wanted);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 4);
          await shows(page, id, before);
        }
      }
      // A width that means nothing is refused in words.
      const rev = await deckRev(page);
      await typeWidth(page, "0");
      const words = say.shapeLineWidthWrong!.replace("{from}", "0.1").replace("{to}", "64");
      await page.getByText(words).first().waitFor({ state: "attached" });
      await shows(page, "shapeLineWidth", "3");
      assert.equal(await deckRev(page), rev);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " a new width or color of an outline of the style or the layout, or of a connector, is written alone, in both languages", async t => {
    const { page, errors } = await openNotes(t, outlinesPptx);
    const red = '<a:solidFill><a:srgbClr val="C80028"/></a:solidFill>';
    for (const lang of ["ar", "en"] as const) {
      const say = await inLanguage(page, lang);
      // [which, its name in the file, its width and its color as shown]
      for (const [i, named, width, color] of [
        [0, "Styled", "2", "#f97316"], [1, "Placeholder", "3", "#f97316"], [2, "Grouped", "2", "#f97316"],
        [4, "Straight Connector 6", "2.25", "#2563eb"], [6, "Straight Connector 8", "0.75", "#2563eb"],
      ] as const) {
        await pickShape(page, i);
        await shows(page, "shapeLineWidth", width);
        await shows(page, "shapeOutline", color);
        const connector = i === 4 || i === 6;
        assert.equal(await page.locator("#shapeOutlineLabel").innerText(), connector ? say.shapeLine : say.shapeOutline);
        // A connector has a line, and no fill or letters.
        for (const id of ["shapeFill", "shapeTextColor", "shapeFont", "shapeArabicFont", "shapeSize", "shapeBold", "shapeSizeLarger", "shapeAlignLeft", "shapeNoOutline"]) {
          assert.equal(await page.locator("#" + id).isDisabled(), connector, `${named}: ${id}`);
        }
        const was = await savedOutline(page, named);
        const [wide, painted] = i === 4
          ? [was.replace('w="28575"', 'w="57150"'), was.replace('schemeClr val="accent1"', 'srgbClr val="C80028"')]
          : i === 6
            ? [was.replace("<a:ln>", '<a:ln w="57150">'), was.replace("<a:ln>", "<a:ln>" + red)]
            : ['<a:ln w="57150"/>', `<a:ln>${red}</a:ln>`];
        for (const [change, id, before, after, wanted] of [
          [() => typeWidth(page, "4.5"), "shapeLineWidth", width, "4.5", wide],
          [() => paintOutline(page, "#c80028"), "shapeOutline", color, "#c80028", painted],
        ] as const) {
          assert.notEqual(wanted, was);
          const rev = await deckRev(page);
          await change();
          await isRev(page, rev + 1);
          await shows(page, id, after);
          assert.equal(await savedOutline(page, named), wanted, named);
          await page.locator("#shara2e7Undo:enabled").click();
          await isRev(page, rev + 2);
          await shows(page, id, before);
          assert.equal(await savedOutline(page, named), was, named);
        }
      }
    }
    assert.deepEqual(errors, []);
  });

  test(name + " the size and the place of a shape are short, named and in order, and a shape without text has a name, in both languages", async t => {
    const { page, errors } = await openNotes(t, outlinesPptx);
    const plain = (text: string) => text.replace(/[\u2066-\u2069]/g, "").replace(/\u00a0/g, " ");
    // Where each of `parts` is in the element, and on how many lines.
    const places = (selector: string, parts: string[]) => page.locator(selector).evaluate((el, parts) => {
      const text = el.firstChild as Text;
      let from = 0;
      return parts.map(part => {
        const at = text.data.indexOf(part, from);
        if (at < 0) throw new Error(`${part} is not in ${text.data}`);
        from = at + part.length;
        const range = document.createRange();
        range.setStart(text, at);
        range.setEnd(text, from);
        const boxes = [...range.getClientRects()].filter(box => box.width > 0);
        const top = Math.min(...boxes.map(box => box.top));
        return { x: Math.min(...boxes.map(box => box.left)), lines: boxes.filter(box => box.top > top + 8).length + 1 };
      });
    }, parts);
    for (const [lang, names, words] of [
      ["ar", ["مستطيل 260 × 150", "مستطيل 260 × 150.3", "مستطيل مستدير الزوايا", "شكل بيضاوي", "Straight Connector 6", "Own", "Straight Connector 8"],
        ["العرض", "الارتفاع", "الزاوية"]],
      ["en", ["Rectangle 260 × 150", "Rectangle 260 × 150.3", "Rounded rectangle", "Ellipse", "Straight Connector 6", "Own", "Straight Connector 8"],
        ["Width", "Height", "Angle"]],
    ] as const) {
      await inLanguage(page, lang);
      await page.locator("#shara2e7ShapeList").getByText(names[2], { exact: true }).waitFor();
      assert.deepEqual((await page.locator("#shara2e7ShapeList bdi").allTextContents()).map(plain), names);
      await pickShape(page, 1);
      const [width, height, angle] = words;
      await page.waitForFunction(
        want => document.getElementById("slideSelection")?.textContent?.replace(/[\u2066-\u2069]/g, "").replace(/\u00a0/g, " ") === want,
        `${width} 260 · ${height} 150.3\nX 360 · Y 60\n${angle} 0°`);
      // The width stands left of the height in the list, in both directions of the page.
      const [w, h] = await places("#shara2e7ShapeList li:nth-child(2) bdi", ["260", "150.3"]);
      assert.ok(w!.x < h!.x, `${lang}: ${w!.x} ${h!.x}`);
      // A name and its value are on one line, and the name comes first in its direction.
      const info = await page.locator("#slideSelection").evaluate(el => el.textContent!.match(/\u2068[^]*?\u2069\u2069/g)!);
      assert.equal(info.length, 5);
      for (const [n, at] of (await places("#slideSelection", info)).entries()) assert.equal(at.lines, 1, info[n]);
      const [label, value] = await places("#slideSelection", [width, "260"]);
      assert.ok(lang === "ar" ? label!.x > value!.x : label!.x < value!.x, `${lang}: ${label!.x} ${value!.x}`);
      const [x, at] = await places("#slideSelection", ["X", "360"]);
      assert.ok(x!.x < at!.x, `${lang}: ${x!.x} ${at!.x}`);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " looking through the fonts with the keys is one choice, and the font of the theme can come back", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    const was = await deckRev(page);
    // Enter takes the font the keys stopped at, and so does leaving the list.
    for (const [i, id, theme, key, leave] of [
      [0, "shapeFont", "DejaVu Sans", "ArrowUp", () => page.keyboard.press("Enter")],
      [1, "shapeArabicFont", "Amiri", "ArrowDown", () => page.locator("#shapeSize").focus()],
    ] as const) {
      await shows(page, id, theme);
      const font = page.locator("#" + id);
      await font.focus();
      for (let n = 0; n < 3; n += 1) await page.keyboard.press(key);
      const chosen = await font.inputValue();
      assert.ok(chosen !== "" && chosen !== theme, `${id}: ${chosen}`);
      await leave();
      await isRev(page, was + i * 3 + 1);
      await shows(page, id, chosen);
      await page.locator("#shara2e7Undo:enabled").click();
      await isRev(page, was + i * 3 + 2);
      await shows(page, id, theme);
      await page.locator("#shara2e7Redo:enabled").click();
      await isRev(page, was + i * 3 + 3);
      await shows(page, id, chosen);
    }
    // Escape leaves the font as it is.
    const kept = await page.locator("#shapeFont").inputValue();
    await page.locator("#shapeFont").focus();
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Escape");
    await shows(page, "shapeFont", kept);
    await page.locator("#shapeFont").selectOption("");
    await isRev(page, was + 7);
    await shows(page, "shapeFont", "");
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+S saves a size that is typed and a font the keys stopped at, before they are left", async t => {
    const { page, errors, load } = await openNotes(t, boldPptx);
    const save = async (field: string) => {
      const [file] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("ControlOrMeta+s")]);
      assert.equal(await page.evaluate(() => document.activeElement?.id), field, "the control was not left");
      const saved = await readDownload(file);
      return { saved, xml: unzip(saved).get("ppt/slides/slide1.xml")!.toString() };
    };
    // In a file nothing was changed in, which would be saved as it was opened.
    await page.locator("#shapeSize").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("44");
    const size = await save("shapeSize");
    assert.match(size.xml, /sz="4400"/);
    // And in one that was changed before.
    const font = page.locator("#shapeFont");
    await font.focus();
    await page.keyboard.press("ArrowUp");
    const chosen = await font.inputValue();
    assert.ok(chosen !== "" && chosen !== "DejaVu Sans", chosen);
    const { saved, xml } = await save("shapeFont");
    assert.ok(xml.includes(`<a:latin typeface="${chosen}"`), chosen);
    await closeDoc(page);
    await load(saved);
    await shows(page, "shapeSize", "44");
    await shows(page, "shapeFont", chosen);
    assert.deepEqual(errors, []);
  });

  test(name + " on a Mac, where an arrow opens the list of fonts, the font chosen there applies at once", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await page.evaluate(() => Object.defineProperty(navigator, "platform", { configurable: true, get: () => "MacIntel" }));
    const was = await deckRev(page);
    const font = page.locator("#shapeFont");
    await shows(page, "shapeFont", "DejaVu Sans");
    await font.focus();
    // The list takes the keys while it is open. The page sees the arrow, and then the choice.
    await font.dispatchEvent("keydown", { key: "ArrowDown", code: "ArrowDown", bubbles: true });
    await font.selectOption("Georgia");
    await isRev(page, was + 1);
    assert.equal(await page.evaluate(() => document.activeElement?.id), "shapeFont");
    await shows(page, "shapeFont", "Georgia");
    assert.deepEqual(errors, []);
  });

  test(name + " a slide with twenty large photos stays editable, and its worker is not started again", async t => {
    const { page, errors, load } = await openNotes(t, fittedPptx);
    const log: string[] = [];
    page.on("console", msg => log.push(msg.text()));
    await closeDoc(page);
    // How long the worker takes for each question about a slide: its number is in the envelope.
    await page.evaluate(() => {
      const post = Worker.prototype.postMessage as (...args: unknown[]) => void;
      const state = window as unknown as { __details: number[] };
      state.__details = [];
      const known = new WeakMap<Worker, Map<number, number>>();
      Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
        let asked = known.get(this);
        if (!asked) {
          const mine = asked = new Map<number, number>();
          known.set(this, mine);
          this.addEventListener("message", ev => {
            const header = (ev.data as { header?: unknown } | null)?.header;
            if (!(header instanceof ArrayBuffer) || header.byteLength < 34) return;
            const number = new DataView(header).getUint32(22, true);
            const start = mine.get(number);
            if (start === undefined) return;
            mine.delete(number);
            state.__details.push(Math.round(performance.now() - start));
          });
        }
        const header = (args[0] as { header?: unknown } | undefined)?.header;
        if (header instanceof ArrayBuffer && header.byteLength === 44) {
          const view = new DataView(header);
          if (view.getUint8(34) === 40 && view.getUint8(35) === 5) asked.set(view.getUint32(22, true), performance.now());
        }
        post.apply(this, args);
      } as typeof Worker.prototype.postMessage;
    });
    await load(photosPptx(20));
    assert.equal(await page.locator(SCENE.list).count(), 20);
    const { shapeFillPicture, shapeFillOther } = JSON.parse(readFileSync("crates/maktab-web/locales/en.json", "utf8"));
    const said = () => page.locator("#shapeFillState").innerText();
    await page.waitForFunction(want => document.getElementById("shapeFillState")?.innerText === want, shapeFillPicture);
    const seen: string[] = [];
    // Each edit asks for the slide again, and more of the photos are told by then.
    for (let n = 0; n < 6; n += 1) {
      const was = await deckRev(page);
      await page.locator("#shapeBold").click();
      await isRev(page, was + 1);
      await pressed(page, "shapeBold", n % 2 ? "false" : "true");
    }
    await page.waitForFunction(() => (window as unknown as { __details: number[] }).__details.length >= 7);
    for (let n = 0; n < 20; n += 1) {
      await page.locator(SCENE.list).nth(n).click();
      await page.locator(`#shara2e7ShapeList li:nth-child(${n + 1}) button[aria-pressed="true"]`).waitFor();
      seen.push(await said());
    }
    const times = await page.evaluate(() => (window as unknown as { __details: number[] }).__details);
    console.log(`${name}: 20 photos of 3000 by 2000, ms for each question about the slide: ${times.join(", ")}`);
    assert.ok(seen.every(words => words === shapeFillPicture), seen.map(words => words === shapeFillOther ? "other" : words).join("; "));
    assert.deepEqual(log.filter(line => line.includes("worker.trap")), []);
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+B, I and U change the shape while its text is typed or composed, and never reach the browser", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await page.evaluate(() => {
      const seen = Object.assign(window as unknown as { __left: string[] }, { __left: [] }).__left;
      window.addEventListener("keydown", ev => {
        if (ev.ctrlKey && /^Key[BIU]$/.test(ev.code) && !ev.defaultPrevented) seen.push(ev.code);
      });
    });
    const text = await openText(page);
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" one");
    for (const [key, id] of [["b", "shapeBold"], ["i", "shapeItalic"], ["u", "shapeUnderline"]] as const) {
      await page.keyboard.press("Control+" + key);
      await pressed(page, id, "true");
      assert.ok(await text.evaluate(el => el === document.activeElement), "the caret stays in the text");
    }
    await page.keyboard.type(" two");

    // In the middle of a word of an input method. The key comes with it, as in Firefox.
    const compose = (kind: string, word: string) => text.evaluate((el, [kind, word]) => {
      const area = el as HTMLTextAreaElement;
      if (kind === "input") {
        area.value += word;
        area.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
      } else area.dispatchEvent(new CompositionEvent(kind!, { bubbles: true, data: word }));
    }, [kind, word]);
    await compose("compositionstart", "");
    await compose("input", " كلمة");
    const own = await text.evaluate(el => !el.dispatchEvent(new KeyboardEvent("keydown", {
      key: "b", code: "KeyB", ctrlKey: true, isComposing: true, bubbles: true, cancelable: true,
    })));
    assert.ok(own, "the browser does not get the key");
    await pressed(page, "shapeBold", "false");
    assert.equal(await text.inputValue(), "Contract one two كلمة", "the word is still there");
    await compose("compositionend", " كلمة");
    await page.keyboard.press("Escape");
    await page.locator(SCENE.list).first().getByText("Contract one two كلمة").waitFor();
    await pressed(page, "shapeBold", "false");
    await pressed(page, "shapeItalic", "true");
    assert.deepEqual(await page.evaluate(() => (window as unknown as { __left: string[] }).__left), []);

    // The object can be moved right after, and the move is an undo step of its own.
    const x = await num(page, SCENE.box, "data-shape-x");
    await dragBy(page, SCENE.box, 60, 20);
    await page.waitForFunction(([box, x]) =>
      Number(document.querySelector(box as string)?.getAttribute("data-shape-x")) > (x as number) + 10, [SCENE.box, x] as const);
    await page.locator("#shara2e7Undo:enabled").click();
    await waitNum(page, SCENE.box, "data-shape-x", x);
    await page.locator(SCENE.list).first().getByText("Contract one two كلمة").waitFor();
    await pressed(page, "shapeItalic", "true");
    assert.deepEqual(errors, []);
  });

  test(name + " a size typed while the worker breaks never goes to another object, and the controls work after it", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    const later = (was: number) => page.waitForFunction(
      was => Number(document.querySelector("#shara2e7Editor")?.getAttribute("data-deck-rev")) > was, was);
    const start = await deckRev(page);
    await holdWorker(page);
    // An edit is on its way, and a value is begun.
    await page.locator("#shapeItalic").click();
    await page.locator("#shapeSize").click();
    await page.keyboard.press("Control+a");
    await page.keyboard.type("44");
    const lost = await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
    assert.ok(lost > 0, "an edit was on its way");
    // Only typed text goes on by itself. Another edit waits until the user says so.
    await page.locator("#engineRecover").waitFor();
    assert.equal(await deckRev(page), start);
    await page.locator(SCENE.list).nth(1).click();
    await page.locator('#shara2e7ShapeList li:nth-child(2) button[aria-pressed="true"]').waitFor();
    await shows(page, "shapeSize", "32");
    await page.locator("#engineRecover").click();
    await later(start).catch(async error => {
      const status = await page.locator("#enginePanel").getAttribute("data-engine-status");
      const there = await page.locator("#engineRecover").isVisible();
      throw new Error(`${error.message}; the engine is ${status}, Recover edits is ${there ? "still there" : "gone"}`, { cause: error });
    });
    await pressed(page, "shapeItalic", "false");
    await shows(page, "shapeSize", "32");
    await page.locator("#shapeSizeLarger:enabled").click();
    await shows(page, "shapeSize", "34");
    assert.equal(await page.locator("[data-begun]").count(), 0);
    // The edit went to the shape it was made for, and the first shape has its own size or 44.
    await page.locator(SCENE.list).nth(0).click();
    await pressed(page, "shapeItalic", "true");
    assert.ok(["32", "44"].includes(await page.locator("#shapeSize").inputValue()));
    const rev = await deckRev(page);
    await page.locator("#shapeUnderline").click();
    await later(rev);
    await pressed(page, "shapeUnderline", "true");
    assert.deepEqual(errors, []);
  });

  test(name + " Recover edits stays under the pointer while the worker gets ready", async t => {
    for (const [lang, widths] of [["en", [1280, 700]], ["ar", [900, 390]]] as const) {
      const words = JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>;
      const { page, errors } = await openNotes(t, boldPptx);
      if (lang === "ar") await page.locator('#langToggle[data-lang="ar"]').click();
      await page.locator(`html[lang="${lang}"]`).waitFor();
      for (const [width, italic] of [[widths[0], "true"], [widths[1], "false"]] as const) {
        await page.setViewportSize({ width: 1280, height: 720 });
        const start = await deckRev(page);
        await holdWorker(page);
        await page.locator("#shapeItalic").click();
        await page.setViewportSize({ width, height: 720 });
        const { go } = await breakWorker(page);
        await page.locator("#engineStatus").getByText(words.engineRecovering!, { exact: true }).waitFor();
        await pressRecoverWhileItGetsReady(page, go, words.engineReady!);
        await isRev(page, start + 1);
        await pressed(page, "shapeItalic", italic);
      }
      assert.deepEqual(errors, []);
    }
  });

  test(name + " Recover edits keeps its place when the worker fails a second time", async t => {
    for (const width of [1280, 390]) {
      const { page, errors } = await openNotes(t, boldPptx);
      await holdWorker(page);
      await page.locator("#shapeItalic").click();
      await page.setViewportSize({ width, height: 720 });
      const { fail } = await breakWorker(page);
      const where = await recoveryButtons(page);
      assert.ok(where.recover && where.discard, "both buttons are there");
      await fail();
      await page.locator('#enginePanel[data-engine-status="stopped"]').waitFor();
      await page.locator("#engineRetry").waitFor();
      assert.deepEqual(await recoveryButtons(page), { ...where, discard: null }, "at " + width);
      assert.deepEqual(errors, []);
    }
  });

  test(name + " italic letters lean to the right on the slide, regular and bold", async t => {
    const { page, errors } = await openNotes(t, boldPptx);
    await inkOfFour(page, SCENE.list, SCENE.box);
    for (const box of [0, 1]) {
      await page.locator(SCENE.list).nth(box).click();
      await page.locator(`#shara2e7ShapeList li:nth-child(${box + 1}) button[aria-pressed="true"]`).waitFor();
      const before = await lean(page);
      await page.locator("#shapeItalic").click();
      let after = before;
      for (let tries = 0; tries < 50 && after.lean === before.lean; tries += 1) {
        await page.waitForTimeout(100);
        after = await lean(page);
      }
      assert.ok(after.lean > before.lean + 1, `${box}: ${JSON.stringify({ before, after })}`);
      // The same letters, as heavy as before.
      assert.ok(Math.abs(after.ink - before.ink) < before.ink * 0.15, `${box}: ${JSON.stringify({ before, after })}`);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " the next slide is always shown to the presenter, or said to be loading", async t => {
    const { page, errors } = await openNotes(t);
    const release = await holdWorker(page);
    await page.locator("#shara2e7PresentBtn").click();
    await page.locator("#presenterConsole").waitFor();
    const next = page.locator("#presenterNextCanvas");
    const loading = page.locator("#presenterNextLoading");
    await loading.waitFor();
    assert.match((await loading.textContent())!, /Loading/);
    assert.ok(await next.isHidden(), "no picture of another slide");
    assert.ok(await release() > 0);
    await nextSlideIsShown(page);
    assert.ok(await loading.isHidden());
    const first = await next.getAttribute("data-slide");
    // Forth and back, faster than slides are drawn.
    for (let i = 0; i < 4; i += 1) {
      await page.keyboard.press("PageDown");
      await page.keyboard.press("PageUp");
    }
    await nextSlideIsShown(page);
    assert.equal(await next.getAttribute("data-slide"), first);
    // After the last slide there is none.
    await page.keyboard.press("End");
    await page.locator("#presenterEndOfShow").waitFor();
    assert.ok(await next.isHidden() && await loading.isHidden());
    await page.keyboard.press("Home");
    await nextSlideIsShown(page);
    assert.deepEqual(errors, []);
  });
}
