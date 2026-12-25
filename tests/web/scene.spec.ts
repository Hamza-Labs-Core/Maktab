/**
 * S01-06 browser contract (Rosoom): diagram worker backed by upstream `rosoom-core` +
 * `rosoom-render`, create/move/resize/rotate/connect/Arabic-IME-label/undo, save and reopen
 * `.drawio` and labeled single-page `.svg`, RTL outline without mirroring artwork, both
 * Bitmap and StraightRgba8 pixel transports, inert SVG security (scripts & remote URLs),
 * worker-crash recovery, budget gates, and redacted telemetry across Chromium, Firefox,
 * and WebKit.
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
import { saveMatrix } from "./save-matrix.ts";
import { auditIcons } from "./icons.ts";
import {
  aWordFinishedLateStaysInItsText,
  boldHasMoreInk, closingAsksAboutTypedText, digitsKeepTheFile, dragBy, fieldHasTheEngineFonts, handleNames, holdWorker, keysLeaveAReturnedTextAlone, theFrameGivesWayToOtherShapes, theFrameHoldsATextOnACard, finger, theFrameLosesNoLetter, theFrameMovesTheShapeWhileTyping, theFrameTakesOnlyTheMainButton, theWheelWorksOverTheFrame, aRefusedTextMovesWithItsShape, longNamesKeepTheirStart, num, openText, slowTextIsSavedAfterStay, tap, textIsOver, typedTextOutlivesAFault,
  textStaysInSight, theCaretStaysInAList, thePictureKeepsItsSize, theKeysUndoAndRedo, pressStep, watchStepKeys, titleKeepsItsStart, typeOver, waitNum,
} from "./scene-kit.ts";
import {
  aDragGivenUpLeavesNothing, isAt, aSlowOrBrokenWorkerShowsNoOldPlace, crowdedDrawio, howFastItFollows,
  otherPixels, revision, settledPicture, theDragIsDrawnAsItWillBe, wiredDrawio, aNewConnectorIsClearOnADarkPage,
} from "./drag-kit.ts";
import {
  aDragThatCannotBeSentIsTold, aHeldArrowKeyIsOneStep, aHandleGivenUpOrBrokenIsBack, aPinchOnAHandleOnlyZooms, bentDrawio, everyHandleIsDrawnAsItWillBe, theKeysDoTheSame, theViewGoesToTheFocus,
} from "./line-kit.ts";

const dir = "workers/edge-gateway/public";
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const trapSource = readFileSync(new URL("./fixtures/trap.mjs", import.meta.url), "utf8");
const portsDrawio = readFileSync(new URL("./fixtures/ports.drawio", import.meta.url));

const INERT_REMOTE_SVG = Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180">
    <rect x="10" y="10" width="300" height="160" fill="#dbeafe"/>
    <image href="https://tracker.invalid/pixel.png" x="20" y="20" width="40" height="40"/>
  </svg>`,
  "utf8",
);

const SCRIPT_SVG = Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
    <script>window.__xss = 1</script>
    <rect x="0" y="0" width="200" height="100" fill="#fee2e2"/>
  </svg>`,
  "utf8",
);

/** Three pages of boxes joined by bent lines: fine to draw, too many for the editing tools to list. */
function largeDrawio(): Buffer {
  const bends = `<Array as="points">${'<mxPoint x="5" y="9"/>'.repeat(12)}</Array>`;
  const pages = Array.from({ length: 3 }, (_, p) => {
    const cells = Array.from({ length: 500 }, (_, i) =>
      `<mxCell id="n${i}" value="${i}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${(i % 25) * 70}" y="${Math.floor(i / 25) * 50}" width="60" height="40" as="geometry"/></mxCell>`
      + `<mxCell id="e${i}" value="" style="rounded=0;html=1;" edge="1" parent="1" source="n${i}" target="n${(i + 1) % 500}"><mxGeometry relative="1" as="geometry">${bends}</mxGeometry></mxCell>`,
    ).join("");
    return `<diagram id="p${p}" name="p${p}"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram>`;
  }).join("");
  return Buffer.from(`<mxfile>${pages}</mxfile>`, "utf8");
}

/** Four boxes with the same words, regular and bold, in Latin and in Arabic. */
function boldDrawio(color = ""): Buffer {
  const box = (i: number, text: string, bold: number) =>
    `<mxCell id="b${i}" value="${text}" style="rounded=0;html=1;fontSize=32;fontStyle=${bold};fillColor=#EEF2FF;${color && `fontColor=${color};`}" vertex="1" parent="1"><mxGeometry x="${40 + (i % 2) * 320}" y="${40 + Math.floor(i / 2) * 140}" width="280" height="100" as="geometry"/></mxCell>`;
  const boxes = ["Contract", "عقد الموافقة"].flatMap((text, i) => [box(2 * i, text, 0), box(2 * i + 1, text, 1)]);
  return Buffer.from(`<mxfile><diagram id="p" name="p"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${boxes.join("")}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

/** Two pages: one box on the first, three on the second. */
function twoPageDrawio(): Buffer {
  const box = (id: string, x: number) =>
    `<mxCell id="${id}" value="${id}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${x}" y="40" width="80" height="50" as="geometry"/></mxCell>`;
  const page = (name: string, ids: string[]) =>
    `<diagram id="${name}" name="${name}"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${ids.map((id, i) => box(id, 40 + i * 120)).join("")}</root></mxGraphModel></diagram>`;
  return Buffer.from(`<mxfile>${page("Plan", ["a"])}${page("خطة", ["b", "c", "d"])}</mxfile>`, "utf8");
}

/** Three boxes on the first page. The second page has so much text that the diagram has
 * little room left for more: it holds 128 KiB. */
function nearlyFullDrawio(): Buffer {
  const page = (name: string, texts: string[]) => {
    const cells = texts.map((text, i) =>
      `<mxCell id="${name}${i}" value="${text}" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${40 + (i % 5) * 160}" y="${60 + Math.floor(i / 5) * 90}" width="120" height="60" as="geometry"/></mxCell>`);
    return `<diagram id="${name}" name="${name}"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells.join("")}</root></mxGraphModel></diagram>`;
  };
  const texts = [...Array.from({ length: 31 }, () => "w".repeat(4096)), "w".repeat(2000)];
  return Buffer.from(`<mxfile>${page("Plan", ["one", "two", "three"])}${page("Notes", texts)}</mxfile>`, "utf8");
}

/** One page with more boxes than the drawing tools read at once. */
function hugeDrawio(): Buffer {
  const cells = Array.from({ length: 6000 }, (_, i) =>
    `<mxCell id="n${i}" value="" style="rounded=0;html=1;" vertex="1" parent="1"><mxGeometry x="${(i % 100) * 30}" y="${Math.floor(i / 100) * 30}" width="20" height="20" as="geometry"/></mxCell>`,
  ).join("");
  return Buffer.from(`<mxfile><diagram id="big" name="big"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel></diagram></mxfile>`, "utf8");
}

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
          if (asset === manifest.workers.rosoom && state.traps.length) {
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

async function openApp(browser: Browser, origin: string, forceRgba = false) {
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
  if (forceRgba) {
    await page.addInitScript(() => {
      Object.defineProperty(window, "OffscreenCanvas", { configurable: true, writable: true, value: undefined });
    });
  }
  await page.goto(origin);
  await page.locator("#btnOpenMain").waitFor();
  return { context, page, log, external, errors };
}

async function setLang(page: Page, lang: string) {
  if ((await page.evaluate(() => document.documentElement.lang)) !== lang) {
    await page.locator('#langToggle[data-lang="' + lang + '"]').click();
  }
  await page.waitForFunction(l => document.documentElement.lang === l, lang);
}

async function closeDoc(page: Page) {
  await page.locator("#btnCloseDoc").click();
  await page.locator("#btnOpenTop:focus").waitFor();
}

/** Close a file with changes that are not saved: the page asks first. */
async function discardDoc(page: Page) {
  const asks = page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"]');
  await page.locator("#btnCloseDoc").click();
  await asks.locator(".btn-primary").click();
  await page.locator("#btnOpenTop:focus").waitFor();
  assert.equal(await asks.count(), 0);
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

function assertSceneTelemetryRedacted(log: string[]) {
  const joined = log.join("\n");
  assert.doesNotMatch(
    joined,
    /مُدْخَل A → ٢|بداية A|الخطوة ٢|tracker\.invalid|ports\.drawio|window\.__xss/,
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

test("chromium Save matrix across editors in both languages", async t => {
  const { origin } = await serve(t);
  const browser = await chromium.launch();
  t.after(() => browser.close());
  await saveMatrix(browser, origin);
});

const SCENE = {
  list: '#rosoomOutlineList [data-target-kind="node"] button', box: "#rosoomSelectionOverlay", at: "data-node-", app: "rosoom",
} as const;

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

  /** ports.drawio open for editing, with its first box selected. */
  async function openPorts(t: TestContext) {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const app = await openApp(browser, origin);
    const open = '#rosoomEditor[data-rosoom-nodes="2"]';
    const load = async (buffer: Buffer = portsDrawio, nodes = 2) => {
      await app.page.locator("#fileInput").setInputFiles({
        name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer,
      });
      await app.page.locator(`#rosoomEditor[data-rosoom-nodes="${nodes}"]`).waitFor();
      await app.page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
      await app.page.locator("#rosoomEditText:enabled").waitFor();
    };
    await load();
    return { ...app, open, load };
  }

  test(name + " Rosoom editor: ports.drawio edit/connect/Arabic IME/undo, save/reopen, SVG security, RTL and RGBA", async t => {
    const { state, origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, log, external, errors } = await openApp(browser, origin, false);

    // Budget gates hold for launcher and cold Rosoom worker with zero sibling workers.
    const launcherReport = evaluateLauncherBudget(stagedLauncher(dir));
    assert.ok(launcherReport.ok && launcherReport.totalBytes <= LAUNCHER_BUDGET_BYTES, launcherReport.violations.join(", "));
    const rosoomCold = evaluateColdDocumentBudget([...stagedLauncher(dir), ...stagedDocument(dir, "rosoom")]);
    assert.ok(rosoomCold.ok && rosoomCold.totalBytes <= COLD_DOCUMENT_BUDGET_BYTES, rosoomCold.violations.join(", "));

    await setLang(page, "ar");

    // Open ports.drawio fixture.
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio",
      mimeType: "application/vnd.jgraph.mxfile",
      buffer: portsDrawio,
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"][data-rosoom-edges="1"]').waitFor();
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();

    // Verify no sibling workers were loaded.
    const lazyServed = state.served.map(s => s.path);
    for (const sibling of ["wathaeq", "nosos", "jadawel", "shara2e7"]) {
      assert.ok(!lazyServed.some(p => p.includes(`maktab-wasm-${sibling}`)), `unexpected sibling ${sibling}`);
    }

    // RTL UI does not mirror physical diagram canvas stage.
    assert.equal(await page.evaluate(() => document.documentElement.dir), "rtl");
    assert.equal(await page.locator("#pdfViewport").getAttribute("dir"), "ltr");

    // Add a third node, select it, nudge, resize, rotate, and compose Arabic/mixed label.
    await page.locator("#rosoomAddRect").click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"]').waitFor();
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(0).locator("button").click();
    await page.locator("#rosoomSelectionOverlay").waitFor();
    await page.locator("#pdfViewport").scrollIntoViewIfNeeded();

    // P2.6: Pointer resize handle drag on Rosoom canvas.
    const wBeforeResize = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-w"));
    await page.locator("#rosoomResizeHandle").scrollIntoViewIfNeeded();
    const resizeBox = await page.locator("#rosoomResizeHandle").boundingBox();
    assert.ok(resizeBox, "expected Rosoom resize handle");
    await page.mouse.move(resizeBox.x + resizeBox.width / 2, resizeBox.y + resizeBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(resizeBox.x + resizeBox.width / 2 + 40, resizeBox.y + resizeBox.height / 2 + 30, { steps: 4 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-w")) > prev,
      wBeforeResize,
    );

    // P2.6: Pointer rotate handle drag on Rosoom canvas.
    const angleBefore = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-angle"));
    await page.locator("#rosoomRotateHandle").scrollIntoViewIfNeeded();
    const rotBox = await page.locator("#rosoomRotateHandle").boundingBox();
    assert.ok(rotBox, "expected Rosoom rotate handle");
    await page.mouse.move(rotBox.x + rotBox.width / 2, rotBox.y + rotBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(rotBox.x + rotBox.width / 2 + 60, rotBox.y + rotBox.height / 2 + 60, { steps: 4 });
    await page.mouse.up();
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-angle")) !== prev,
      angleBefore,
    );

    // P2.6: Arrow-key nudge and Shift+Arrow larger-step nudge on #pdfViewport.
    const xBeforeNudge = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-x"));
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-x")) >= prev + 10,
      xBeforeNudge,
    );
    const xAfterSmallNudge = Number(await page.locator("#rosoomSelectionOverlay").getAttribute("data-node-x"));
    await page.keyboard.press("Shift+ArrowRight");
    await page.waitForFunction(
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-x")) >= prev + 45,
      xAfterSmallNudge,
    );

    // P2.6: Port-to-port connector drag from node 1 East port onto node 2.
    await page.locator("#pdfViewport").scrollIntoViewIfNeeded();
    const canvasBox = await page.locator("#engineCanvas").boundingBox();
    const portBox = await page.locator("#rosoomPortEast").boundingBox();
    assert.ok(canvasBox && portBox, "expected Rosoom canvas and East port handle");
    await page.mouse.move(portBox.x + portBox.width / 2, portBox.y + portBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(canvasBox.x + 460, canvasBox.y + 155, { steps: 5 });
    await page.mouse.up();
    await page.locator('#rosoomEditor[data-rosoom-edges="2"]').waitFor();

    // Select node 3 and compose Arabic/mixed label + keyboard-accessible controls.
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(2).locator("button").click();
    await page.locator("#rosoomNudgeRight").click();
    await page.locator("#rosoomResizeLarger").click();
    await page.locator("#rosoomRotate15").click();

    // Compose Arabic + Latin + arrow + Arabic-Indic numeral label and commit as 1 undo step.
    const arabicLabel = "مُدْخَل A → ٢";
    await typeOver(page, arabicLabel);
    assert.equal(await page.locator("#sceneText").getAttribute("dir"), "rtl");
    await page.keyboard.press("Enter");
    await page.locator("#rosoomOutlineList").getByText(arabicLabel, { exact: true }).waitFor();

    // One-step undo reverts the label, redo restores it.
    await page.locator("#rosoomUndo").click();
    await page.waitForFunction(lbl => !document.querySelector("#rosoomOutlineList")?.textContent?.includes(lbl), arabicLabel);
    await page.locator("#rosoomRedo").click();
    await page.locator("#rosoomOutlineList").getByText(arabicLabel, { exact: true }).waitFor();

    // Connect node 2 -> node 3 via keyboard-accessible port button too.
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(1).locator("button").click();
    await page.locator("#rosoomConnectBtn").click();
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(2).locator("button").click();
    await page.locator("#rosoomConnectBtn").click();
    await page.locator('#rosoomEditor[data-rosoom-edges="3"]').waitFor();

    // Save .drawio copy and single-page .svg export.
    const [drawioDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    const savedDrawio = await readDownload(drawioDl);
    assert.match(savedDrawio.toString("utf8"), /<mxfile/);
    assert.ok(savedDrawio.toString("utf8").includes(arabicLabel));

    const [svgDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#rosoomExportSvg").click(),
    ]);
    const savedSvg = await readDownload(svgDl);
    assert.match(savedSvg.toString("utf8"), /<svg/);

    // Close and reopen saved .drawio to verify roundtrip persistence.
    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({
      name: "saved.drawio",
      mimeType: "application/vnd.jgraph.mxfile",
      buffer: savedDrawio,
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"][data-rosoom-edges="3"]').waitFor();
    await page.locator("#rosoomOutlineList").getByText(arabicLabel, { exact: true }).waitFor();
    await closeDoc(page);

    // Security: inert SVG with remote image loads read-only with zero external fetches.
    await page.locator("#fileInput").setInputFiles({
      name: "remote.svg",
      mimeType: "image/svg+xml",
      buffer: INERT_REMOTE_SVG,
    });
    await page.locator("#rosoomReadOnlySvgBanner").waitFor();
    assert.equal(await page.locator("#btnKeepTop").isVisible(), false);
    assert.doesNotMatch(await page.locator("#modeChip").getAttribute("aria-label") ?? "", /Editing in your browser|التحرير في متصفحك/);
    const [svgCopy] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    assert.deepEqual(await readDownload(svgCopy), INERT_REMOTE_SVG);
    assert.match(svgCopy.suggestedFilename(), /\.svg$/);
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    await closeDoc(page);

    // Security: SVG containing <script> is rejected closed without executing script.
    await page.locator("#fileInput").setInputFiles({
      name: "evil.svg",
      mimeType: "image/svg+xml",
      buffer: SCRIPT_SVG,
    });
    // Refused, not only slow: the message is on screen before the script is looked for.
    await page.locator('#enginePanel[data-engine-status="stopped"]').waitFor();
    assert.equal(await page.evaluate(() => (window as unknown as { __xss?: number }).__xss), undefined);
    assert.equal(await page.locator("#enginePanel script, #pdfViewport script").count(), 0);

    // Forced StraightRgba8 fallback path renders Rosoom cleanly.
    const rgbaCtx = await openApp(browser, origin, true);
    await rgbaCtx.page.locator('[data-app="rosoom"]').click();
    await rgbaCtx.page.locator('#enginePanel[data-engine-status="ready"][data-engine-mode="straight_rgba8"]:not([data-engine-frames="0"])').waitFor();
    await rgbaCtx.context.close();

    // Worker trap during Rosoom session recovers cleanly without losing acknowledged edits.
    state.traps.push(10);
    const trapCtx = await openApp(browser, origin, false);
    await trapCtx.page.locator("#fileInput").setInputFiles({
      name: "ports.drawio",
      mimeType: "application/vnd.jgraph.mxfile",
      buffer: portsDrawio,
    });
    await trapCtx.page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    for (let i = 0; i < 6; i++) {
      if ((await trapCtx.page.locator("#enginePanel").getAttribute("data-engine-generation")) === "2") break;
      await trapCtx.page.locator("#rosoomAddRect").click();
      await trapCtx.page.waitForTimeout(120);
    }
    await trapCtx.page.locator('#enginePanel[data-engine-generation="2"][data-engine-status="ready"]').waitFor();
    await trapCtx.context.close();

    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    assertSceneTelemetryRedacted(log);
  });
  test(name + " diagram handles, saved labels and icons follow PowerPoint", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
    });
    const item = (i: number) =>
      page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(i).locator("button");
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    await item(0).click();
    const box = "#rosoomSelectionOverlay";
    await page.locator(box).waitFor();

    // Every control and handle is an icon whose tooltip is its name, in both languages.
    for (const lang of ["ar", "en"]) {
      await setLang(page, lang);
      const ids = (await auditIcons(page, lang)).map(i => i.id);
      for (const id of ["rosoomAddRect", "rosoomUndo", "btnSaveTop", "rosoomResizeHandle-nw", "rosoomRotateHandle"]) {
        assert.ok(ids.includes(id), id + " should be an icon with a tooltip");
      }
      const handles = await handleNames(page, box);
      assert.equal(handles.length, 13, "8 sizes, 1 turn and 4 connectors");
      assert.equal(new Set(handles.map(h => h.label)).size, 13, "each handle has its own name");
    }

    const at = async () => [
      await num(page, box, "data-node-x"), await num(page, box, "data-node-y"),
      await num(page, box, "data-node-w"), await num(page, box, "data-node-h"),
    ];
    const [x, y, w, h] = await at();
    // The left edge moves and the right edge stays.
    await dragBy(page, "#rosoomResizeHandle-w", -40, 25);
    await waitNum(page, box, "data-node-x", x - 40);
    assert.deepEqual(await at(), [x - 40, y, w + 40, h]);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-x", x);

    // Shift keeps the proportions from a corner.
    await dragBy(page, "#rosoomResizeHandle", 80, 0, { keys: ["Shift"] });
    await waitNum(page, box, "data-node-w", w + 80);
    assert.ok(Math.abs((await num(page, box, "data-node-h")) - h * (w + 80) / w) <= 2);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-w", w);

    // Alt turns the 10 px grid off.
    await dragBy(page, "#rosoomResizeHandle", 33, 13, { keys: ["Alt"] });
    await waitNum(page, box, "data-node-w", w + 33, 1);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-w", w);

    // Shift turns in 15 degree steps.
    await dragBy(page, "#rosoomRotateHandle", 90, 30, { keys: ["Shift"] });
    await page.waitForFunction(() => {
      const turn = Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-angle"));
      return turn > 0 && turn % 15 === 0;
    });
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-angle", 0, 0);

    // A shaky click, the right button and Escape leave the shape where it was.
    await dragBy(page, "#rosoomResizeHandle", 2, 2);
    await dragBy(page, "#rosoomResizeHandle", 60, 60, { button: "right" });
    await page.keyboard.press("Escape");
    await dragBy(page, "#rosoomResizeHandle", 60, 60, { release: false });
    await waitNum(page, box, "data-node-w", w + 60);
    await page.keyboard.press("Escape");
    await waitNum(page, box, "data-node-w", w, 0);
    await page.mouse.up();
    // A nudge after them is the only new edit, so nothing was sent in between.
    await page.locator("#rosoomNudgeRight").click();
    await waitNum(page, box, "data-node-x", x + 10);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-x", x);
    assert.deepEqual(await at(), [x, y, w, h]);

    // A label typed and left is saved, and Undo shows it gone.
    const before = await item(0).innerText();
    await typeOver(page, "typed and left");
    await item(1).click();
    await page.locator("#rosoomOutlineList").getByText("typed and left").waitFor();
    await item(0).click();
    assert.equal(await (await openText(page)).inputValue(), "typed and left");
    await page.locator("#rosoomUndo:enabled").click();
    await item(0).filter({ hasNotText: "typed and left" }).waitFor();
    assert.equal(await item(0).innerText(), before);
    // Typed and saved at once: the file has it.
    await typeOver(page, "in the file");
    const [saved] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    assert.match((await readDownload(saved)).toString("utf8"), /in the file/);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram too large for the editing tools opens with a clear read-only message", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    const big = largeDrawio();
    assert.ok(big.length > 700_000);
    await page.locator("#fileInput").setInputFiles({
      name: "big.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: big,
    });
    for (const [lang, words] of [["en", /too large to edit here/], ["ar", /أكبر من أن يُحرَّر/]] as const) {
      await setLang(page, lang);
      await page.locator("#rosoomViewOnlyBanner").waitFor();
      assert.match(await page.locator("#rosoomViewOnlyBanner").innerText(), words);
    }
    // The diagram itself is on screen, and nothing offers to edit it.
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    for (const id of ["rosoomAddRect", "rosoomUndo", "rosoomDelete", "rosoomEditText"]) {
      assert.ok(await page.locator("#" + id).isDisabled(), id + " must be off");
    }
    // The keys of Undo and Redo stay with the browser.
    await watchStepKeys(page);
    await page.locator("#pdfViewport").focus();
    for (const keys of ["Control+z", "Control+y"]) await pressStep(page, keys, false);
    const [copy] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    assert.ok((await readDownload(copy)).length > 100_000);
    // A document that fits does not keep the message.
    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    assert.ok(await page.locator("#rosoomViewOnlyBanner").isHidden());
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram that cannot be edited says why, and a hidden label is told, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    const open = (cells: string) => page.locator("#fileInput").setInputFiles({
      name: "groups.drawio", mimeType: "application/vnd.jgraph.mxfile",
      buffer: Buffer.from(`<mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>${cells}</root></mxGraphModel>`, "utf8"),
    });
    const box = (id: string, parent: string, style = "") =>
      `<mxCell id="${id}" value="${id}" style="${style}" vertex="1" parent="${parent}"><mxGeometry x="40" y="40" width="120" height="60" as="geometry"/></mxCell>`;
    const told = async (banner: string, words: Record<string, RegExp>) => {
      for (const [lang, text] of Object.entries(words)) {
        await setLang(page, lang);
        await page.locator(banner).waitFor();
        assert.match(await page.locator(banner).innerText(), text);
      }
    };

    await open(box("a", "1", `myKey=${"x".repeat(5000)};`));
    await told("#rosoomViewOnlyBanner", {
      en: /viewing only\. The style of a shape is too long\. You can still save a copy/,
      ar: /للعرض فقط\. نمط أحد الأشكال أطول من اللازم\. ما زال/,
    });
    assert.ok(await page.locator("#rosoomReadOnlySvgBanner").isHidden(), "it is no SVG");
    assert.ok(await page.locator("#rosoomHiddenLabelBanner").isHidden());
    assert.ok(await page.locator("#rosoomAddRect").isDisabled());
    await closeDoc(page);

    // A group without a size: its label is not shown, and it cannot get one here.
    await open('<mxCell id="g" value="Bare" style="group;transparentBounds=1;" vertex="1" parent="1"><mxGeometry as="geometry"/></mxCell>'
      + box("inside", "g"));
    await told("#rosoomHiddenLabelBanner", {
      en: /label of a group is not shown here\. It stays in the file, also when you save it/,
      ar: /لا تظهر هنا تسمية إحدى المجموعات\. تبقى في الملف حتى بعد حفظه/,
    });
    assert.ok(await page.locator("#rosoomViewOnlyBanner").isHidden());
    await closeDoc(page);

    // A group with a size and no label can be selected and moved, not typed in.
    await open('<mxCell id="g" value="" style="group;" vertex="1" parent="1"><mxGeometry x="20" y="20" width="300" height="200" as="geometry"/></mxCell>'
      + box("inside", "g"));
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    assert.ok(await page.locator("#rosoomHiddenLabelBanner").isHidden());
    const items = page.locator('#rosoomOutlineList [data-target-kind="node"] button');
    await items.filter({ hasText: "inside" }).click();
    await page.locator("#rosoomEditText:enabled").waitFor();
    await items.filter({ hasNotText: "inside" }).click();
    await page.locator("#rosoomEditText:disabled").waitFor();
    await page.locator("#rosoomNudgeRight:enabled").waitFor();
    assert.deepEqual(errors, []);
  });

  test(name + " digits 1 to 5 typed in a label keep the open diagram", async t => {
    const { page, open } = await openPorts(t);
    await openText(page);
    await digitsKeepTheFile(page, "#sceneText", "ports.drawio", open);
    assert.match(await page.locator("#sceneText").inputValue(), /12345/);
  });

  test(name + " digits 1 to 5 pressed on the diagram, its list and its buttons keep it open", async t => {
    const { page, open } = await openPorts(t);
    for (const place of ["#pdfViewport", "#rosoomOutlineList button", "#rosoomAddRect"]) {
      await digitsKeepTheFile(page, place, "ports.drawio", open);
    }
  });

  test(name + " a long file name in the top bar is cut at its end and keeps its extension, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    for (const [file, extension] of [
      ["Northern region customer request for vendor services and storage yard, final-dark.drawio", ".drawio"],
      ["طلب خدمات الموردين لساحة التخزين في المنطقة الشمالية النسخة النهائية المعتمدة من الإدارة.drawio", ""],
    ] as const) {
      await page.locator("#fileInput").setInputFiles({
        name: file, mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
      await titleKeepsItsStart(page, file, extension);
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " a long name in the diagram's list is cut at its end, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await longNamesKeepTheirStart(page, '#rosoomOutlineList [data-target-kind="node"] button');
    assert.deepEqual(errors, []);
  });

  test(name + " a label is typed on the diagram itself: live, one undo step, by mouse, keys, touch and input method", async t => {
    const { page, errors } = await openPorts(t);
    const box = "#rosoomSelectionOverlay";
    const item = (i: number) =>
      page.locator('#rosoomOutlineList [data-target-kind="node"]').nth(i).locator("button");
    const text = page.locator("#sceneText");
    const old = await item(0).innerText();
    // The label has no field in the editor's bars and panels, neither now nor while it is
    // typed: only the look of an object is chosen there (its text size is a number), and a file.
    // The fields for the look do not hold the label either.
    const look = ["shapeTextColor", "shapeFill", "shapeOutline", "shapeLineWidth", "shapeSize"];
    const noFieldForTheLabel = async (label: string) => {
      assert.ok(label.trim());
      assert.deepEqual(await page.locator("#rosoomEditor").evaluate((editor, { look, label }) =>
        [...editor.querySelectorAll('input:not([type=file]), textarea, [contenteditable], [role="textbox"]')]
          .filter(el => !look.includes(el.id)
            || ((el as HTMLInputElement).value ?? el.textContent ?? "").includes(label))
          .map(el => el.outerHTML), { look, label }), []);
    };
    await noFieldForTheLabel(old);
    await page.locator(box).waitFor();

    // A double-click puts the caret in the label, where the label is.
    const at = (await page.locator(box).boundingBox())!;
    const middle = [at.x + at.width / 2, at.y + at.height / 2] as const;
    await page.mouse.dblclick(...middle);
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), old);
    await textIsOver(page, box);
    await noFieldForTheLabel(old);
    assert.ok((await text.getAttribute("aria-label"))?.trim());

    // The document follows every letter, before anything is confirmed.
    await page.keyboard.press("End");
    await page.keyboard.type(" live");
    await item(0).getByText("live").waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    assert.ok(await text.evaluate(el => el === document.activeElement), "typing goes on");
    await noFieldForTheLabel("live");
    // Shift+Enter starts a line, Enter finishes and leaves the shape selected.
    await page.keyboard.press("Shift+Enter");
    await page.keyboard.type("two");
    assert.match(await text.inputValue(), /live\ntwo$/);
    await fieldHasTheEngineFonts(page);
    await textStaysInSight(page, box, 0.2, () => page.keyboard.press("Enter"));
    await page.locator("#pdfViewport:focus").waitFor();
    await page.locator(box).waitFor();
    await item(0).getByText("two").waitFor();
    // All of it is one step.
    await page.locator("#rosoomUndo:enabled").click();
    await item(0).filter({ hasNotText: "live" }).waitFor();
    assert.equal(await item(0).innerText(), old);

    // Escape keeps what was typed.
    await openText(page);
    await page.keyboard.type("+");
    await page.keyboard.press("Escape");
    await text.waitFor({ state: "hidden" });
    await item(0).getByText("+").waitFor();

    // A composed word reaches the document once it is finished.
    await openText(page);
    const compose = (type: string, value: string) => text.evaluate((el, [kind, now]) => {
      (el as HTMLTextAreaElement).value = now!;
      el.dispatchEvent(kind === "input"
        ? new InputEvent("input", { bubbles: true, isComposing: true })
        : new CompositionEvent(kind!, { bubbles: true, data: now }));
    }, [type, value]);
    await compose("compositionstart", "");
    await compose("input", "مرح");
    await page.waitForTimeout(300);
    assert.equal(await text.inputValue(), "مرح", "the shell leaves the word alone");
    assert.doesNotMatch(await item(0).innerText(), /مرح/);
    await compose("compositionend", "مرحبا");
    await item(0).getByText("مرحبا").waitFor();
    assert.equal(await text.getAttribute("dir"), "rtl");
    // A click on the empty page finishes too.
    const canvas = (await page.locator("#engineCanvas").boundingBox())!;
    await page.mouse.click(canvas.x + canvas.width - 8, canvas.y + canvas.height - 8);
    await text.waitFor({ state: "hidden" });

    // A tap on the selected shape opens its text; the button does the same.
    await item(0).click();
    await page.locator(box).waitFor();
    await tap(page, box);
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.press("Escape");
    await page.locator("#rosoomEditText").click();
    await page.locator("#sceneText:focus").waitFor();

    // Opened from the list with F2, the caret goes back to the entry it came from.
    await item(0).press("F2");
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.press("Escape");
    await page.locator('#rosoomOutlineList [data-target-kind="node"] button:focus').getByText("مرحبا").waitFor();
    // Also when the list is made anew because the name has changed.
    await item(0).press("F2");
    await page.locator("#sceneText:focus").waitFor();
    await page.keyboard.type("!");
    await page.keyboard.press("Enter");
    await page.locator('#rosoomOutlineList [data-target-kind="node"] button:focus').getByText("!").waitFor();

    // A connector is typed on its line, from the list with F2.
    await page.locator('#rosoomOutlineList [data-target-kind="edge"] button').first().press("F2");
    await page.locator("#sceneText:focus").waitFor();
    await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
    await text.fill("on the line");
    // Saved while the caret is still in it.
    const [saved] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#btnSaveTop").click(),
    ]);
    assert.match((await readDownload(saved)).toString("utf8"), /on the line/);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram closed right after typing asks, and keeps or drops the text as told", async t => {
    const { page, errors, load } = await openPorts(t);
    await closingAsksAboutTypedText(page, load);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram saved after Stay, while its text was on its way, is not marked unsaved", async t => {
    const { page, errors, load } = await openPorts(t);
    await slowTextIsSavedAfterStay(page, load, false);
    await page.keyboard.press("Escape");
    await slowTextIsSavedAfterStay(page, load, true);
    assert.deepEqual(errors, []);
  });

  test(name + " a label whose worker breaks before it is confirmed is sent again and saved", async t => {
    const { page, errors, load } = await openPorts(t);
    await typedTextOutlivesAFault(page, load, '#rosoomOutlineList [data-target-kind="node"] button');
    assert.deepEqual(errors, []);
  });

  test(name + " a word composed in a label while another node is pressed stays in its own label", async t => {
    const { page, errors } = await openPorts(t);
    await aWordFinishedLateStaysInItsText(
      page, '#rosoomOutlineList [data-target-kind="node"] button', "#rosoomSelectionOverlay");
    assert.deepEqual(errors, []);
  });

  test(name + " a refused label that comes back to its node is not changed by keys meant for another one", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "full.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: nearlyFullDrawio(),
    });
    const list = '#rosoomOutlineList [data-target-kind="node"] button';
    await page.locator(list).nth(2).waitFor();
    await keysLeaveAReturnedTextAlone(page, {
      list,
      box: "#rosoomSelectionOverlay",
      at: ["data-node-x", "data-node-y"],
      remove: "#rosoomDelete",
      others: ["#rosoomConnectBtn"],
      tooMuch: first => first + "\n" + "w".repeat(4000),
    });
    // Connect was pressed while nobody had chosen the item: no connector begins there.
    const connect = async (i: number) => {
      await page.locator(list).nth(i).click();
      await page.waitForFunction(
        ([sel, i]) => document.querySelectorAll(sel as string)[i as number]?.getAttribute("aria-pressed") === "true",
        [list, i] as const);
      await page.locator("#rosoomConnectBtn").click();
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    };
    await connect(1);
    assert.equal(await page.locator("#rosoomEditor").getAttribute("data-rosoom-edges"), "0");
    await connect(2);
    await page.locator('#rosoomEditor[data-rosoom-edges="1"]').waitFor();
    assert.deepEqual(errors, []);
  });

  test(name + " the frame of a shape moves, resizes and turns it while its text is typed, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameMovesTheShapeWhileTyping(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape dragged by its frame loses no letter: touch, input method, slow worker, one line", async t => {
    const { page, errors } = await openPorts(t);
    await page.locator("#rosoomAddText").click();
    await page.locator(SCENE.list).nth(2).waitFor();
    await theFrameLosesNoLetter(page, SCENE, 2);
    assert.deepEqual(errors, []);
  });

  test(name + " a right-click on the frame of a text neither ends the typing nor moves the shape", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameTakesOnlyTheMainButton(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape beside or on top of the selected one is reached through its frame: mouse, finger, turned", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameGivesWayToOtherShapes(page, SCENE, "#rosoomAddRect");
    assert.deepEqual(errors, []);
  });

  test(name + " a connector and the ports are reached through the frame of the selected shape", async t => {
    const { page, errors } = await openPorts(t);
    const box = "#rosoomSelectionOverlay";
    await page.locator(box).waitFor();
    const names = await page.locator(SCENE.list + " bdi").allTextContents();
    const place = async () => [await num(page, box, "data-node-x"), await num(page, box, "data-node-y")];
    const was = await place();
    await page.locator("#engineCanvas").evaluate(el => el.scrollIntoView({ block: "center" }));
    // Where the connector leaves the box, beside the handle in the middle of that side.
    const at = (await page.locator(box).boundingBox())!;
    const [x, y] = [at.x + at.width + 4, at.y + at.height / 2 + 9];
    assert.ok(await page.evaluate(([x, y]) => document.elementFromPoint(x!, y!)!.hasAttribute("data-edge"), [x, y]));
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 40, y + 30, { steps: 4 });
    await page.mouse.up();
    const line = page.locator('#rosoomOutlineList [data-target-kind="edge"] button').first();
    await page.waitForFunction(() => document.querySelector('#rosoomOutlineList [data-target-kind="edge"] button')?.getAttribute("aria-pressed") === "true");
    // The next letter is for the connector, and nothing has moved.
    await page.locator("#pdfViewport:focus").waitFor();
    await page.keyboard.type("n");
    await page.keyboard.press("Escape");
    await line.getByText("n", { exact: true }).waitFor();
    assert.deepEqual(await page.locator(SCENE.list + " bdi").allTextContents(), names);
    // A finger takes hold of the end that is near and puts it beside the shape. A tap opens
    // the text of the connector.
    const text = page.locator("#sceneText");
    await text.waitFor({ state: "hidden" });
    const start = '#rosoomLine [data-line-part="start"]';
    await page.locator(start + '[data-look="attached"]').waitFor();
    const rev = await revision(page);
    await finger(page, [x, y], 40);
    await page.locator(`#rosoomLine[data-line-rev="${rev + 1}"] [data-line-part="start"][data-look="free"]`).waitFor();
    await isAt(page, rev + 1);
    // It is where the finger let go, at the nearest place of the grid, in one step.
    const put = (await page.locator(start).boundingBox())!;
    const off = [put.x + put.width / 2 - x - 40, put.y + put.height / 2 - y - 40];
    assert.ok(off.every(by => Math.abs(by) <= 6), `${off} from the finger`);
    assert.equal(await revision(page), rev + 1);
    assert.ok(await text.isHidden());
    await page.locator("#rosoomUndo:enabled").click();
    await page.locator(start + '[data-look="attached"]').waitFor();
    await finger(page, [x, y]);
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await text.inputValue(), "n");
    await page.keyboard.press("Escape");
    await page.locator(SCENE.list).first().click();
    await page.locator(box).waitFor();
    assert.deepEqual(await place(), was);
    // Each port is on top of the frame.
    for (const port of ["North", "South", "East", "West"]) {
      const on = await page.locator("#rosoomPort" + port).evaluate(el => {
        const r = el.getBoundingClientRect();
        return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.id;
      });
      assert.equal(on, "rosoomPort" + port);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " the diagram keeps its size and place after typing: Escape, Save, a click, another window, zoom", async t => {
    const { page, errors } = await openPorts(t);
    await page.setViewportSize({ width: 1440, height: 900 });
    const sized = () => page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) =>
      [el.clientWidth, el.clientHeight].map(css => Math.round(css * devicePixelRatio)));
    await thePictureKeepsItsSize(page, SCENE, [0.5, 0.9], sized,
      () => page.locator("#rosoomZoomLevel").selectOption("50"));
    assert.deepEqual(errors, []);
  });

  test(name + " the wheel over the frame of a shape scrolls and zooms the diagram", async t => {
    const { page, errors } = await openPorts(t);
    await theWheelWorksOverTheFrame(page, SCENE);
    assert.deepEqual(errors, []);
  });

  test(name + " a text box on a card is moved by its frame and the card stays: mouse, finger, typing, turned", async t => {
    const { page, errors } = await openPorts(t);
    await theFrameHoldsATextOnACard(page, SCENE, "#rosoomAddRect");
    assert.deepEqual(errors, []);
  });

  test(name + " a refused text moves with its shape", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "full.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: nearlyFullDrawio(),
    });
    await page.locator(SCENE.list).nth(2).waitFor();
    await aRefusedTextMovesWithItsShape(page, SCENE, "w".repeat(4000));
    assert.deepEqual(errors, []);
  });

  test(name + " an edited diagram asks before it is closed or replaced; a key on a selected node types its label", async t => {
    const { page, open } = await openPorts(t);
    const dialog = page.getByRole("alertdialog", { name: /unsaved edits/i });
    const stay = dialog.getByRole("button", { name: "Stay on current file", exact: true });
    const label = page.locator("#sceneText");
    // A key pressed on the canvas with a node selected starts its label, as in PowerPoint.
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("7");
    await page.locator("#sceneText:focus").waitFor();
    assert.equal(await label.inputValue(), "7");
    await page.keyboard.type("ب");
    assert.equal(await label.inputValue(), "7ب");
    // Typed text counts as an edit, sent or not.
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    await page.locator("#btnCloseDoc").click();
    await dialog.waitFor();
    await stay.click();
    await dialog.waitFor({ state: "hidden" });
    await page.locator(open).waitFor();

    // An edit made with a button.
    await page.locator("#rosoomAddRect").click();
    const edited = '#rosoomEditor[data-rosoom-nodes="3"]';
    await page.locator(edited).waitFor();
    await page.locator("#modeChip.dirty").waitFor({ state: "attached" });
    // Opening another file asks first and keeps the edited diagram when told to.
    await page.locator("#fileInput").setInputFiles({
      name: "ports.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: portsDrawio,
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

    // Saved as a diagram, it closes without asking.
    await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
    await closeDoc(page);
  });

  test(name + " a bold label has more ink than a regular one, in Latin and Arabic", async t => {
    const { page, errors } = await openPorts(t);
    await page.locator("#fileInput").setInputFiles({
      name: "bold.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: boldDrawio(),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="4"]').waitFor();
    await boldHasMoreInk(page, SCENE.list, SCENE.box);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram opened over another shows nothing of the old one, and never its page without the text", async t => {
    const { page, errors } = await openPorts(t);
    // What is on the canvas in each frame of the screen, from when the new shapes are listed.
    await page.evaluate(() => {
      const canvas = () => document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
      const old = canvas().toDataURL();
      const state = Object.assign(window as unknown as { __seen: Array<"old" | "empty" | number> }, { __seen: [] });
      const look = () => {
        requestAnimationFrame(look);
        if (!document.querySelector('#rosoomEditor[data-rosoom-nodes="4"]') || state.__seen.length >= 600) return;
        const c = canvas();
        const { data } = c.getContext("2d")!.getImageData(0, 0, c.width, c.height);
        let [solid, letters] = [0, 0];
        for (let p = 0; p < data.length; p += 4) {
          if (data[p + 3]! > 0) solid += 1;
          if (data[p + 3]! > 200 && data[p]! > 150 && data[p + 1]! < 90 && data[p + 2]! < 90) letters += 1;
        }
        state.__seen.push(solid === 0 ? "empty" : c.toDataURL() === old ? "old" : letters);
      };
      look();
    });
    await page.locator("#fileInput").setInputFiles({
      name: "bold.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: boldDrawio("#D00000"),
    });
    // Nobody touches the page, and the text comes by itself.
    await page.waitForFunction(() => {
      const last = (window as unknown as { __seen: Array<string | number> }).__seen.slice(-20);
      return last.length === 20 && last.every(seen => seen === last[0] && typeof seen === "number");
    });
    const seen = await page.evaluate(() => (window as unknown as { __seen: Array<"old" | "empty" | number> }).__seen);
    const all = seen.at(-1) as number;
    const told = `${seen.filter(s => s === "empty").length} empty of ${seen.length}, then ${[...new Set(seen)].join(", ")}`;
    console.log(`${name}: the canvas after the new shapes were listed: ${told}`);
    assert.ok(all > 200, "the text is drawn: " + told);
    assert.ok(!seen.includes("old"), told);
    assert.ok(seen.every(s => typeof s !== "number" || s > all * 0.9), told);
    assert.deepEqual(errors, []);
  });

  test(name + " Rosoom keeps the workspace transparent and the file background intact", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    for (const fallback of [false, true]) {
      const { page, context } = await openApp(browser, origin, fallback);
      await setLang(page, fallback ? "ar" : "en");
      await page.setViewportSize(fallback ? {width: 390, height: 844} : {width: 1024, height: 700});
      if (await page.locator("html").getAttribute("data-theme") !== "dark") await page.locator("#themeToggle").click();
      const canvas = page.locator("#engineCanvas");
      for (const color of ["#1C1F24", "#FFFFFF", ""]) {
        const bg = color ? `background="${color}"` : "";
        const source = Buffer.from(`<mxfile><diagram name="Page"><mxGraphModel pageWidth="280" pageHeight="180" ${bg}>
          <root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" vertex="1" parent="1" style="fillColor=#119988;"><mxGeometry x="12" y="12" width="30" height="20" as="geometry"/></mxCell>
          </root></mxGraphModel></diagram></mxfile>`);
        await page.locator("#fileInput").setInputFiles({name:"page.drawio", mimeType:"application/vnd.jgraph.mxfile", buffer:source});
        await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
        await page.locator("#rosoomFitPage").click();
        const expected = color === "#1C1F24" ? [28,31,36,255] : [255,255,255,255];
        const checkPage = async () => {
          await page.waitForFunction(expected => {
            const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
            const ctx = c.getContext("2d")!;
            const center = ctx.getImageData(c.width >> 1, c.height >> 1, 1, 1).data;
            return expected.every((v,i) => center[i] === v) &&
              [[0,0],[c.width-1,0],[0,c.height-1],[c.width-1,c.height-1]]
                .every(([x,y]) => ctx.getImageData(x,y,1,1).data[3] === 0);
          }, expected);
          assert.equal(await canvas.evaluate(c => getComputedStyle(c).backgroundColor), "rgba(0, 0, 0, 0)");
        };
        await checkPage();
        // Shrinking the page must erase the previous frame, including on the bitmap path.
        await page.locator("#rosoomZoomLevel").selectOption("50");
        await page.waitForFunction(() => {
          const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
          const row = c.getContext("2d")!.getImageData(0, c.height >> 1, c.width, 1).data;
          let width = 0;
          for (let i = 3; i < row.length; i += 4) if (row[i]) width++;
          return Math.abs(width * c.clientWidth / c.width - 140) < 3;
        });
        await checkPage();
        const stage = page.locator("#pdfViewport");
        const backdrop = () => stage.evaluate(el => getComputedStyle(el).backgroundColor);
        const dark = await backdrop();
        await page.locator("#themeToggle").click();
        await page.locator('html[data-theme="light"]').waitFor();
        assert.notEqual(await backdrop(), dark);
        await checkPage();
        await page.locator("#themeToggle").click();
        await page.locator('html[data-theme="dark"]').waitFor();
        await page.emulateMedia({media:"print"});
        assert.equal(await stage.evaluate(el => getComputedStyle(el).backgroundImage), "none");
        await checkPage();
        await page.emulateMedia({media:"screen"});
        const download = async (id: string) => {
          const [file] = await Promise.all([page.waitForEvent("download"), page.locator(id).click()]);
          return readDownload(file);
        };
        assert.deepEqual(await download("#btnSaveTop"), source);
        if (color) assert.ok((await download("#rosoomExportSvg")).toString().toUpperCase().includes(color));
        await closeDoc(page);
      }
      await context.close();
    }
  });

  test(name + " the caret stays with its letters when a list gets other numbers or loses a bullet, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    const open = async (file: string | Buffer) => {
      const label = String(file).replaceAll("<", "&lt;").replaceAll(">", "&gt;");
      const source = `<mxfile><diagram name="List"><mxGraphModel pageWidth="400" pageHeight="260">
        <root><mxCell id="0"/><mxCell id="1" parent="0"/>
        <mxCell id="n" value="${label}" vertex="1" parent="1" style="html=1;fontSize=16;"><mxGeometry x="20" y="20" width="360" height="200" as="geometry"/></mxCell>
        </root></mxGraphModel></diagram></mxfile>`;
      if (await page.locator("#rosoomEditor[data-rosoom-nodes]").isVisible()) await closeDoc(page);
      await page.locator("#fileInput").setInputFiles({
        name: "list.drawio", mimeType: "application/vnd.jgraph.mxfile",
        buffer: typeof file === "string" ? Buffer.from(source) : file,
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
      await page.locator('#rosoomOutlineList [data-target-kind="node"] button').first().click();
      await page.locator("#rosoomEditText:enabled").waitFor();
    };
    const save = async () => {
      const [download] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      const file = await readDownload(download);
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      return { file, markup: file.toString("utf8").replaceAll("&lt;", "<").replaceAll("&gt;", ">") };
    };
    for (const [lang, rows, words] of [
      ["en", ["One", "Two", "Three", "Four"], ["My ", " more", "ルート"]],
      ["ar", ["واحد", "اثنان", "ثلاثة", "أربعة"], ["رقم ", " أيضًا", "مرحبا"]],
    ] as const) {
      await setLang(page, lang);
      await theCaretStaysInAList(page, open, save, rows, words);
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a diagram whose text lost formatting to an edit is saved only after a yes, asked again only for another label, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    let downloads = 0;
    page.on("download", () => downloads++);
    const asked: string[] = [];
    let answer = false;
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return answer ? dialog.accept() : dialog.dismiss();
    });
    const save = async () => {
      const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
      const saved = (await readDownload(file)).toString("utf8");
      await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
      return saved;
    };
    for (const [lang, first, second, said] of [
      ["en", "To do", "One", /• Part of the formatting of the text you edited/],
      ["ar", "المهام", "واحد", /• جزء من تنسيق النص الذي عدّلته/],
    ] as const) {
      await setLang(page, lang);
      const label = `&lt;b&gt;${first}&lt;/b&gt;&lt;hr&gt;${second}`;
      await page.locator("#fileInput").setInputFiles({
        name: "line.drawio", mimeType: "application/vnd.jgraph.mxfile",
        buffer: Buffer.from(`<mxfile><diagram name="Line"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" value="${label}" vertex="1" parent="1" style="html=1;"><mxGeometry x="40" y="40" width="200" height="100" as="geometry"/></mxCell>
          <mxCell id="m" value="${label}" vertex="1" parent="1" style="html=1;"><mxGeometry x="40" y="180" width="200" height="100" as="geometry"/></mxCell>
          </root></mxGraphModel></diagram></mxfile>`),
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
      const choose = async (i: number) => {
        await page.locator(SCENE.list).nth(i).click();
        await page.waitForFunction(
          ([list, i]) => document.querySelectorAll(list as string)[i as number]?.getAttribute("aria-pressed") === "true",
          [SCENE.list, i] as const);
        await page.locator("#rosoomEditText:enabled").waitFor();
      };
      await choose(0);
      asked.length = 0;
      answer = false;
      // An edit that keeps the line is saved without a question.
      assert.equal(await (await openText(page)).inputValue(), `${first}\n${second}`);
      await page.keyboard.type("!");
      await page.keyboard.press("Escape");
      assert.match(await save(), /&lt;hr/);
      assert.deepEqual(asked, []);
      // As one row the label has no place for it.
      await typeOver(page, `${first} ${second}`);
      await page.keyboard.press("Escape");
      downloads = 0;
      await Promise.all([page.waitForEvent("dialog"), page.locator("#btnSaveTop").click()]);
      assert.equal(asked.length, 1);
      assert.match(asked[0]!, said);
      // The diagram is still open and can be edited.
      await openText(page);
      await page.keyboard.type("?");
      await page.keyboard.press("Escape");
      assert.equal(downloads, 0, "a no saves nothing");
      answer = true;
      const saved = await save();
      assert.equal(asked.length, 2);
      assert.equal(saved.split("&lt;hr").length - 1, 1, "only the other label has its line");
      // What was agreed to is not asked again, also after more typing in that label.
      await save();
      await openText(page);
      await page.keyboard.type("?");
      await page.keyboard.press("Escape");
      await save();
      assert.equal(asked.length, 2);
      // Another label is.
      await choose(1);
      await typeOver(page, `${first} ${second}`);
      await page.keyboard.press("Escape");
      assert.doesNotMatch(await save(), /&lt;hr/);
      assert.equal(asked.length, 3);
      assert.match(asked[2]!, said);
      // Not in another language either, and not with an empty list when it is taken back.
      await setLang(page, lang === "en" ? "ar" : "en");
      await save();
      await page.locator("#rosoomUndo:enabled").click();
      assert.match(await save(), /&lt;hr/);
      await setLang(page, lang);
      assert.equal(asked.length, 3);
      // The file had the line again, so this is new. The box takes it along.
      await choose(1);
      await typeOver(page, `${first} ${second}`);
      await page.keyboard.press("Escape");
      await save();
      assert.equal(asked.length, 4);
      await page.locator("#rosoomDelete:enabled").click();
      await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
      await save();
      assert.equal(asked.length, 4);
      await closeDoc(page);
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a diagram edited while a save asks what it loses is not saved without the question", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    const asked: string[] = [];
    page.on("dialog", dialog => {
      asked.push(dialog.message());
      return dialog.accept();
    });
    await page.locator("#fileInput").setInputFiles({
      name: "line.drawio", mimeType: "application/vnd.jgraph.mxfile",
      buffer: Buffer.from(`<mxfile><diagram name="Line"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>
        <mxCell id="n" value="&lt;b&gt;To do&lt;/b&gt;&lt;hr&gt;One" vertex="1" parent="1" style="html=1;"><mxGeometry x="40" y="40" width="200" height="100" as="geometry"/></mxCell>
        </root></mxGraphModel></diagram></mxfile>`),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
    await page.locator(SCENE.list).first().click();
    await page.locator("#rosoomEditText:enabled").waitFor();
    // This edit loses nothing and stays, so the diagram is not the opened file after Undo:
    // that one would be written at once, without asking the worker.
    await openText(page);
    await page.keyboard.type("!");
    await page.keyboard.press("Escape");
    await typeOver(page, "To do One!");
    await page.keyboard.press("Escape");
    await page.locator("#rosoomUndo:enabled").click();
    await page.locator("#rosoomRedo:enabled").waitFor();
    let downloads = 0;
    page.on("download", () => downloads++);
    // Save, then the rows are one again before the worker answers.
    const release = await holdWorker(page);
    await page.locator("#btnSaveTop").click();
    await page.locator("#rosoomRedo:enabled").click();
    assert.deepEqual(asked, []);
    assert.equal(downloads, 0, "the save waits for the worker");
    const [file] = await Promise.all([page.waitForEvent("download"), release()]);
    assert.doesNotMatch((await readDownload(file)).toString("utf8"), /&lt;hr/, "the edit is in the file");
    assert.equal(asked.length, 1, "asked once, before the file is written");
    assert.match(asked[0]!, /• Part of the formatting of the text you edited/);
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " a save followed by an edit and a picture gives both files, or says which one is missing, in both languages", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    const files: string[] = [];
    page.on("download", file => files.push(file.suggestedFilename().replace(/^.*\./, "")));
    const come = async (n: number) => {
      for (let i = 0; i < 200 && files.length < n; i++) await page.waitForTimeout(50);
      assert.equal(files.length, n, files.join());
    };
    for (const lang of ["en", "ar"] as const) {
      const s = JSON.parse(readFileSync(new URL("../../crates/maktab-web/locales/" + lang + ".json", import.meta.url), "utf8"));
      await setLang(page, lang);
      await page.locator("#fileInput").setInputFiles({
        name: "one.drawio", mimeType: "application/vnd.jgraph.mxfile",
        buffer: Buffer.from(`<mxfile><diagram name="One"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" value="One" vertex="1" parent="1"><mxGeometry x="40" y="40" width="200" height="100" as="geometry"/></mxCell>
          </root></mxGraphModel></diagram></mxfile>`),
      });
      await page.locator('#rosoomEditor[data-rosoom-nodes="1"]').waitFor();
      await page.locator(SCENE.list).first().click();
      // Two edits. One stays when the other is undone, so the diagram is never the opened
      // file, which would be written without the worker.
      for (const letter of ["!", "?"]) {
        const before = Number(await page.locator("#enginePanel").getAttribute("data-engine-rev"));
        await openText(page);
        await page.keyboard.type(letter);
        await page.keyboard.press("Escape");
        await page.waitForFunction(
          rev => Number(document.querySelector("#enginePanel")!.getAttribute("data-engine-rev")) > rev, before);
      }
      const undo = page.locator("#rosoomUndo:enabled"), redo = page.locator("#rosoomRedo:enabled");
      await undo.waitFor();

      // The question about the save is on its way when the edit comes, then the picture.
      files.length = 0;
      let release = await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await undo.click();
      await page.locator("#rosoomExportSvg").click();
      assert.deepEqual(files, [], "both wait");
      await release();
      await come(2);
      assert.deepEqual(files, ["drawio", "svg"], "in the order they were asked for");

      // The save waits for an edit, and so does the picture.
      files.length = 0;
      await redo.waitFor();
      release = await holdWorker(page);
      await redo.click();
      await page.locator("#btnSaveTop").click();
      await page.locator("#rosoomExportSvg").click();
      assert.deepEqual(files, [], "both wait");
      await release();
      await come(2);
      assert.deepEqual(files, ["drawio", "svg"]);

      // The worker breaks with the question. The picture is still written, and with it the
      // user is told which file is missing.
      files.length = 0;
      await undo.click();
      await redo.waitFor();
      await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#rosoomExportSvg").click();
      await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
      await come(1);
      assert.deepEqual(files, ["svg"]);
      const parts = s.saveOtherFailed.split("{files}") as string[];
      await page.waitForFunction(([before, after]) => {
        const text = document.querySelector("#toast.show")?.textContent?.trim() ?? "";
        return text.startsWith(before!) && text.endsWith(after!) && text.includes(".drawio");
      }, parts);

      // Closed before the save is written: the user is told that there is no file.
      files.length = 0;
      await page.locator('#enginePanel[data-engine-status="ready"]').waitFor();
      await page.locator('#modeChip.dirty').waitFor({ state: "attached" });
      release = await holdWorker(page);
      await page.locator("#btnSaveTop").click();
      await page.locator("#btnCloseDoc").click();
      await page.locator('.confirm-dialog[aria-labelledby="dirtyTitle"] .btn-primary').click();
      await page.locator("#btnOpenTop:focus").waitFor();
      await page.waitForFunction(why => document.querySelector("#toast.show")?.textContent?.trim() === why,
        s.saveClosed as string);
      await release();
      assert.deepEqual(files, []);
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " letters without a colour are white on a dark page and black on a light one, also while typed", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, context, errors } = await openApp(browser, origin);
    // The page decides, not the look of the app, so each is with the other one here.
    for (const [lang, word, line] of [["en", "Plan", "Revise"], ["ar", "خطة", "إعادة"]] as const) {
      await setLang(page, lang);
      for (const [theme, paper, ink] of [["light", "#1C1F24", 255], ["dark", "#FFFFFF", 0]] as const) {
        if (await page.locator("html").getAttribute("data-theme") !== theme) await page.locator("#themeToggle").click();
        await page.locator(`html[data-theme="${theme}"]`).waitFor();
        const source = `<mxfile><diagram name="Page"><mxGraphModel pageWidth="320" pageHeight="200" background="${paper}">
          <root><mxCell id="0"/><mxCell id="1" parent="0"/>
          <mxCell id="n" value="${word}" vertex="1" parent="1" style="text;html=0;align=center;verticalAlign=middle;fontSize=40;"><mxGeometry x="20" y="20" width="280" height="60" as="geometry"/></mxCell>
          <mxCell id="e" value="${line}" edge="1" parent="1" style="curved=1;html=0;strokeWidth=2.5;strokeColor=#698EFF;fontSize=40;rosoomAutoCurve=1;"><mxGeometry relative="1" as="geometry"><mxPoint x="10" y="150" as="sourcePoint"/><mxPoint x="310" y="150" as="targetPoint"/></mxGeometry></mxCell>
          </root></mxGraphModel></diagram></mxfile>`;
        await page.locator("#fileInput").setInputFiles({
          name: "page.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: Buffer.from(source),
        });
        await page.locator('#rosoomEditor[data-rosoom-nodes="1"][data-rosoom-edges="1"]').waitFor();
        await page.locator("#rosoomFitPage").click();
        /** Wait until the upper and the lower half of the page have letters or none. */
        const letters = (upper: boolean, lower: boolean) => page.waitForFunction(([ink, ...wanted]) => {
          const c = document.querySelector<HTMLCanvasElement>("#engineCanvas")!;
          const { data } = c.getContext("2d")!.getImageData(0, 0, c.width, c.height);
          const rows: number[] = [];
          let named = 0;
          for (let y = 0; y < c.height; y++) {
            let own = 0, sheet = 0;
            for (let i = y * c.width * 4; i < (y + 1) * c.width * 4; i += 4) {
              if (data[i + 3] !== 255) continue;
              sheet++;
              if (data[i] === ink && data[i + 1] === ink && data[i + 2] === ink) own++;
              // The dark blue the engine gave such labels before.
              if (data[i] === 35 && data[i + 1] === 57 && data[i + 2] === 82) named++;
            }
            if (sheet) rows.push(own);
          }
          const half = rows.length >> 1;
          const sum = (part: number[]) => part.reduce((a, b) => a + b, 0);
          const found = [sum(rows.slice(0, half)), sum(rows.slice(half))];
          return rows.length > 100 && !named && found.every((n, i) => wanted[i] ? n > 40 : n === 0);
        }, [ink, upper, lower] as const);
        await letters(true, true);
        for (const [kind, text] of [["node", word], ["edge", line]] as const) {
          await page.locator(`#rosoomOutlineList [data-target-kind="${kind}"] button`).first().press("F2");
          const field = page.locator("#sceneText");
          await page.locator("#sceneText:focus").waitFor();
          await page.locator('.scene-text[style*="opacity: 1"]').waitFor();
          const color = () => field.evaluate(el => getComputedStyle(el).color);
          assert.equal(await field.inputValue(), text);
          assert.equal(await color(), `rgb(${ink}, ${ink}, ${ink})`, `${kind} in ${lang} on ${paper}`);
          // The field stands in for the drawn letters.
          await letters(kind !== "node", kind !== "edge");
          await field.fill(text + "2");
          assert.equal(await color(), `rgb(${ink}, ${ink}, ${ink})`);
          await page.keyboard.press("Enter");
          await page.locator("#sceneText").waitFor({ state: "hidden" });
          await letters(true, true);
        }
        // What is only shown is not saved.
        const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
        const saved = (await readDownload(file)).toString("utf8");
        assert.ok(saved.includes(word + "2") && saved.includes(line + "2"), saved);
        assert.doesNotMatch(saved, /fontColor/);
        await page.locator("#modeChip:not(.dirty)").waitFor({ state: "attached" });
        await closeDoc(page);
      }
    }
    assert.deepEqual(errors, []);
    await context.close();
  });

  test(name + " diagram pages as tabs, zoom by buttons, list, Ctrl+wheel and pinch, and fit", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "pages.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: twoPageDrawio(),
    });
    const editor = page.locator("#rosoomEditor");
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"][data-rosoom-page="0"]').waitFor();
    const tabs = page.locator('#rosoomPageTabs [role="tab"]');
    assert.equal(await tabs.count(), 2);
    assert.deepEqual(await tabs.allInnerTexts(), ["Plan", "خطة"]);
    assert.equal(await tabs.nth(0).getAttribute("aria-selected"), "true");

    // A tab shows its page; the arrow keys move along the tabs.
    await tabs.nth(1).click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"][data-rosoom-page="1"]').waitFor();
    assert.equal(await tabs.nth(1).getAttribute("aria-selected"), "true");
    await page.locator('#rosoomPageTabs [aria-selected="true"]').focus();
    await page.keyboard.press("ArrowLeft");
    await page.locator('#rosoomEditor[data-rosoom-nodes="1"][data-rosoom-page="0"]').waitFor();
    await page.keyboard.press("ArrowRight");
    await page.locator('#rosoomEditor[data-rosoom-page="1"]').waitFor();

    // Zoom buttons, the zoom list and fit.
    const zoom = async () => Number(await editor.getAttribute("data-rosoom-zoom"));
    assert.equal(await zoom(), 100);
    await page.locator("#rosoomZoomIn").click();
    await page.locator('#rosoomEditor[data-rosoom-zoom="125"]').waitFor();
    await page.locator("#rosoomZoomOut").click();
    await page.locator('#rosoomEditor[data-rosoom-zoom="100"]').waitFor();
    await page.locator("#rosoomZoomLevel").selectOption("200");
    await page.locator('#rosoomEditor[data-rosoom-zoom="200"]').waitFor();
    assert.equal(await page.locator("#rosoomZoomLevel").inputValue(), "200");
    await page.locator("#rosoomFitPage").click();
    await page.waitForFunction(() => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) !== 200);
    const fitted = await zoom();

    // Ctrl+wheel zooms around the pointer; the wheel alone moves the page.
    const canvas = page.locator("#engineCanvas, canvas.engine-canvas").first();
    const box = (await canvas.boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -300);
    await page.keyboard.up("Control");
    await page.waitForFunction(f => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) > f, fitted);
    const zoomed = await zoom();
    await page.mouse.wheel(0, 120);
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    assert.equal(await zoom(), zoomed, "the wheel alone does not zoom");

    // Two fingers spreading apart zoom in.
    await canvas.evaluate(el => {
      const r = el.getBoundingClientRect();
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const send = (type: string, id: number, x: number) =>
        el.dispatchEvent(new PointerEvent(type, {
          pointerId: id, pointerType: "touch", isPrimary: id === 11, clientX: x, clientY: cy, bubbles: true, buttons: type === "pointerup" ? 0 : 1,
        }));
      send("pointerdown", 11, cx - 20);
      send("pointerdown", 12, cx + 20);
      for (let step = 1; step <= 5; step++) {
        send("pointermove", 12, cx + 20 + step * 12);
      }
      send("pointerup", 11, cx - 20);
      send("pointerup", 12, cx + 80);
    });
    await page.waitForFunction(z => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-zoom")) > z, zoomed);
    // The pinch moved nothing in the diagram.
    assert.equal(await page.locator("#rosoomUndo").isDisabled(), true);

    // The page tabs and zoom controls are icons with tooltips, named in both languages.
    for (const lang of ["ar", "en"]) {
      await setLang(page, lang);
      const ids = (await auditIcons(page, lang)).map(i => i.id);
      for (const id of ["rosoomZoomIn", "rosoomZoomOut", "rosoomFitPage"]) {
        assert.ok(ids.includes(id), id + " should be an icon with a tooltip");
      }
      const level = page.locator("#rosoomZoomLevel");
      const tip = await level.getAttribute("aria-describedby");
      assert.equal(await page.locator("#" + tip + " .tip-text").textContent(), await level.getAttribute("aria-label"));
      assert.equal(/[\u0600-\u06FF]/.test((await level.getAttribute("aria-label"))!), lang === "ar");
      assert.ok(await page.locator("#rosoomPageTabs").getAttribute("aria-label"));
    }
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl resizes from the centre, and a second drag before the first is confirmed is kept", async t => {
    const { page } = await openPorts(t);
    const box = "#rosoomSelectionOverlay";
    await page.locator(box).waitFor();
    const at = async () => [
      await num(page, box, "data-node-x"), await num(page, box, "data-node-y"),
      await num(page, box, "data-node-w"), await num(page, box, "data-node-h"),
    ];
    const [x, y, w, h] = await at();
    // Ctrl: both sides move, the centre stays.
    await dragBy(page, "#rosoomResizeHandle-e", 30, 0, { keys: ["Control"] });
    await waitNum(page, box, "data-node-w", w + 60);
    const [x2, y2, w2, h2] = await at();
    assert.ok(Math.abs(x2 - (x - 30)) <= 2, `left edge ${x2}`);
    assert.ok(Math.abs(x2 + w2 / 2 - (x + w / 2)) <= 2, "the centre stays");
    assert.deepEqual([y2, h2], [y, h]);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, box, "data-node-w", w);

    // Two moves made one after the other, without waiting: both count. Alt turns
    // snapping off, so the shape lands exactly where it is dropped, not on a guide.
    const rev = Number(await page.locator("#rosoomEditor").getAttribute("data-rosoom-rev"));
    await dragBy(page, box, 40, 0, { keys: ["Alt"] });
    await dragBy(page, box, 0, 30, { keys: ["Alt"] });
    await page.locator(`#rosoomEditor[data-rosoom-rev="${rev + 2}"]`).waitFor();
    await waitNum(page, box, "data-node-x", x + 40);
    await waitNum(page, box, "data-node-y", y + 30);
  });

  test(name + " a new connector is clear on a dark page while it is drawn and after it", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    for (const [lang, file] of [["en", "Contract_approval"], ["ar", "اعتماد_العقود"]] as const) {
      await setLang(page, lang);
      await load(readFileSync(new URL(`./fixtures/desktop/${file}-dark.drawio`, import.meta.url)), 9);
      await aNewConnectorIsClearOnADarkPage(page, "#1C1F24");
      await discardDoc(page);
    }
    assert.deepEqual(errors, []);
  });

  for (const lang of ["en", "ar"]) {
    test(name + " what is dragged in a diagram is drawn as it will be, with its connectors: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(wiredDrawio(), 3);
      await theDragIsDrawnAsItWillBe(page, lang);
      assert.deepEqual(errors, []);
    });
  }

  for (const lang of ["en", "ar"] as const) {
    test(name + " the ends and bends of a connector are drawn as they will be, and are saved: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(bentDrawio(), 3);
      await everyHandleIsDrawnAsItWillBe(page, lang, async () => {
        const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
        const saved = await readDownload(file);
        await closeDoc(page);
        await load(saved, 3);
        return saved.toString();
      });
      assert.deepEqual(errors, []);
    });

    test(name + " the ends and bends of a connector from the keyboard, each with a name: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(bentDrawio(), 3);
      await theKeysDoTheSame(page, WORDS[lang]!);
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      assert.ok(ids.includes("rosoomLine0"), "the handles are looked at too: " + ids);
      await aDragThatCannotBeSentIsTold(page, WORDS[lang]!);
      await theViewGoesToTheFocus(page);
      assert.deepEqual(errors, []);
    });

    test(name + " an arrow key that is held down in a diagram is one undo step: " + lang, async t => {
      const { page, load, errors } = await openPorts(t);
      await setLang(page, lang);
      await closeDoc(page);
      await load(bentDrawio(), 3);
      await aHeldArrowKeyIsOneStep(page);
      assert.deepEqual(errors, []);
    });
  }

  test(name + " a bend that is given up is back: a finger, Escape, a double click, a broken worker", async t => {
    const { page, load } = await openPorts(t);
    await closeDoc(page);
    await load(bentDrawio(), 3);
    await aHandleGivenUpOrBrokenIsBack(page);
  });

  test(name + " two fingers zoom a diagram when the first is on a handle, and nothing is changed", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    await load(bentDrawio(), 3);
    await aPinchOnAHandleOnlyZooms(page);
    assert.deepEqual(errors, []);
  });

  test(name + " a drag in a diagram that is given up leaves nothing: no shape, Escape, a finger", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    await load(wiredDrawio(), 3);
    await aDragGivenUpLeavesNothing(page);
    assert.deepEqual(errors, []);
  });

  test(name + " a drag in a diagram never shows the old place again: slow worker, broken worker", async t => {
    const { page, load } = await openPorts(t);
    await closeDoc(page);
    await load(wiredDrawio(), 3);
    await aSlowOrBrokenWorkerShowsNoOldPlace(page);
  });

  test(name + " the picture follows a drag in a diagram of 500 shapes and 499 connectors: measured", async t => {
    const { page, load, errors } = await openPorts(t);
    await closeDoc(page);
    await load(crowdedDrawio(500), 500);
    const seen = await howFastItFollows(page, "#rosoomSelectionOverlay", 60);
    const size = await page.locator("#engineCanvas").evaluate((el: HTMLCanvasElement) => `${el.width}x${el.height}`);
    t.diagnostic(`${name}: ${seen.pictures} pictures of ${size} for 60 moves, ${seen.middle} ms from one to the next, at most ${seen.slowest} ms`);
    // Measured on the test machines: 75 to 103 ms from one to the next, and at most 111 ms.
    assert.ok(seen.pictures > 3 && seen.middle <= 400 && seen.slowest <= 1000, "it follows while it is dragged: " + JSON.stringify({ ...seen, rest: "", during: "" }));
    await page.mouse.up();
    await page.locator('#rosoomEditor[data-rosoom-rev="1"]').waitFor();
    assert.equal(await otherPixels(page, seen.during, await settledPicture(page)), 0);
    assert.deepEqual(errors, []);
  });

  test(name + " a diagram too large even to read whole opens read-only with what fits", async t => {
    const { origin } = await serve(t);
    const browser = await engine.launch();
    t.after(() => browser.close());
    const { page, errors } = await openApp(browser, origin);
    await page.locator("#fileInput").setInputFiles({
      name: "huge.drawio", mimeType: "application/vnd.jgraph.mxfile", buffer: hugeDrawio(),
    });
    await page.locator("#rosoomViewOnlyBanner").waitFor();
    for (const [lang, words] of [["en", /too large to edit here/], ["ar", /أكبر من أن يُحرَّر/]] as const) {
      await setLang(page, lang);
      assert.match(await page.locator("#rosoomViewOnlyBanner").innerText(), words);
    }
    // What fits is drawn and listed, and the editor says part is left out.
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    await page.locator("#rosoomPartialBanner").waitFor();
    // Read-only diagrams list no shapes; what fits is drawn on the canvas.
    const ink = await page.locator("#engineCanvas").evaluate((c: HTMLCanvasElement) => {
      const d = c.getContext("2d")!.getImageData(0, 0, c.width, c.height).data;
      let n = 0;
      for (let i = 0; i < d.length; i += 4) {
        if (d[i + 3] > 0 && (d[i] < 160 || d[i + 1] < 160 || d[i + 2] < 160)) n++;
      }
      return n;
    });
    assert.ok(ink > 200, "the shapes that fit are drawn: " + ink + " dark pixels");
    assert.equal(await page.getByText(/can.t be shown here/i).count(), 0);
    assert.ok(await page.locator("#rosoomAddRect").isDisabled());
    assert.deepEqual(errors, []);
  });

  const EDGE = '#rosoomOutlineList [data-target-kind="edge"] button';
  const WORDS = Object.fromEntries((["en", "ar"] as const).map(lang =>
    [lang, JSON.parse(readFileSync(`crates/maktab-web/locales/${lang}.json`, "utf8")) as Record<string, string>]));
  const diagramRev = (page: Page) => num(page, "#rosoomEditor", "data-rosoom-rev");
  const isDiagramRev = (page: Page, rev: number) => page.waitForFunction(
    rev => Number(document.querySelector("#rosoomEditor")?.getAttribute("data-rosoom-rev")) === rev, rev);
  /** The control or button `id` holds `want`. */
  const holds = (page: Page, id: string, want: string) => page.waitForFunction(([id, want]) => {
    const el = document.getElementById(id!) as HTMLInputElement | null;
    return (el?.getAttribute("aria-pressed") ?? el?.value) === want;
  }, [id, want] as const).catch(async (cause: Error) => {
    const seen = await page.evaluate(() => [...document.querySelectorAll("#shapeLook [id]")].map(el =>
      `${el.id}=${el.getAttribute("aria-pressed") ?? (el as HTMLInputElement).value ?? el.textContent}`));
    throw new Error(`${id} is not ${want}: ${seen.join("; ")}`, { cause });
  });
  const paint = async (page: Page, id: string, color: string) => {
    await page.locator("#" + id).fill(color);
    await page.locator("#" + id).dispatchEvent("change");
  };
  const typeWidth = async (page: Page, width: string) => {
    await page.locator("#shapeLineWidth").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type(width);
  };

  test(name + " Ctrl+Z and Ctrl+Y undo and redo in a diagram from every place but a field that is typed in, in both languages", async t => {
    const { page, errors } = await openPorts(t);
    await theKeysUndoAndRedo(page, {
      undo: "rosoomUndo", redo: "rosoomRedo", area: "pageAreaDiagram", remove: "#rosoomDelete",
      rev: () => diagramRev(page), isRev: rev => isDiagramRev(page, rev),
      places: [SCENE.list, "#rosoomAddRect", "#shapeFill", "#shapeLineWidth", "#rosoomZoomLevel"],
      size: "#shapeLineWidth", typed: [],
    });
    assert.deepEqual(errors, []);
  });

  test(name + " the look of a shape and a connector: each choice is one undo step and is saved, in both languages", async t => {
    const { page, errors, load } = await openPorts(t);
    // [the control, what is done, before, after]
    type Choice = [string, () => Promise<unknown>, string, string];
    const press = (id: string) => () => page.locator("#" + id).click();
    const width = (text: string) => async () => { await typeWidth(page, text); await page.keyboard.press("Enter"); };
    const all = async (choices: Choice[]) => {
      for (const [id, choose, before, after] of choices) {
        await holds(page, id, before);
        const was = await diagramRev(page);
        await choose();
        await holds(page, id, after);
        await isDiagramRev(page, was + 1);
        await page.locator("#rosoomUndo:enabled").click();
        await holds(page, id, before);
        await isDiagramRev(page, was + 2);
        await page.locator("#rosoomRedo:enabled").click();
        await holds(page, id, after);
        await isDiagramRev(page, was + 3);
      }
    };
    const start = await page.locator("#shapeTextColor").inputValue();
    // The file names no width. draw.io draws such a line 1 wide, and so does the engine.
    await holds(page, "shapeLineWidth", "1");
    await all([
      ["shapeTextColor", () => paint(page, "shapeTextColor", "#a00020"), start, "#a00020"],
      ["shapeFill", () => paint(page, "shapeFill", "#fff0c0"), "#dae8fc", "#fff0c0"],
      ["shapeOutline", () => paint(page, "shapeOutline", "#0050c0"), "#6c8ebf", "#0050c0"],
      ["shapeLineWidth", width("٤٫٢٥"), "1", "4.25"],
    ]);
    // Another colour leaves the width as it is.
    await paint(page, "shapeOutline", "#0050c1");
    await holds(page, "shapeOutline", "#0050c1");
    await holds(page, "shapeLineWidth", "4.25");
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeOutline", "#0050c0");
    // None, and a colour again.
    for (const [none, id] of [["shapeNoFill", "shapeFill"], ["shapeNoOutline", "shapeOutline"]] as const) {
      const had = await page.locator("#" + id).inputValue();
      await page.locator("#" + none).click();
      await page.locator(`#${id}State`).getByText(WORDS.en!.shapeNone!, { exact: true }).waitFor();
      assert.ok(await page.locator("#" + none).isDisabled());
      await page.locator("#rosoomUndo:enabled").click();
      await holds(page, id, had);
      await page.locator(`#${none}:enabled`).waitFor();
    }
    // A width that means nothing is refused in words, and changes nothing.
    const was = await diagramRev(page);
    await width("wide")();
    await holds(page, "shapeLineWidth", "4.25");
    await page.getByText("Type a line width from 0.1 to 64.").first().waitFor({ state: "attached" });
    assert.equal(await diagramRev(page), was);

    // A width begun for the shape stays with it when the connector is pressed.
    await typeWidth(page, "2");
    await page.locator(EDGE).first().click();
    await holds(page, "shapeLineWidth", "1");
    await page.locator(SCENE.list).first().click();
    await holds(page, "shapeLineWidth", "2");

    await page.locator(EDGE).first().click();
    const line = await page.locator("#shapeOutline").inputValue();
    await all([
      ["shapeOutline", () => paint(page, "shapeOutline", "#108030"), line, "#108030"],
      ["shapeLineWidth", width("3"), "1", "3"],
      ["shapeDashed", press("shapeDashed"), "false", "true"],
    ]);
    for (const id of ["shapeTextColor", "shapeFill", "shapeNoFill", "shapeNoOutline"]) {
      assert.ok(await page.locator("#" + id).isDisabled(), id);
    }

    // What cannot be changed says why, in both languages. Everything is inside its panel.
    await page.locator("#rosoomAddText").click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="3"]').waitFor();
    const note = page.locator("#shapeLookNote");
    for (const lang of ["ar", "en"] as const) {
      await page.setViewportSize({ width: 1440, height: 1000 });
      if (await page.evaluate(() => document.documentElement.lang) !== lang) {
        await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      }
      await page.locator(`html[lang="${lang}"]`).waitFor();
      const words = WORDS[lang]!;
      for (const [entry, own] of [
        [page.locator(EDGE).first(), "shapeNoteConnector"],
        [page.locator(SCENE.list).nth(2), "shapeNoteTextBox"],
        [page.locator(SCENE.list).first(), "shapeNoteDashes"],
      ] as const) {
        await entry.click();
        await note.getByText(words[own]!).waitFor();
        for (const id of ["shapeFont", "shapeSize", "shapeBold"]) assert.ok(await page.locator("#" + id).isEnabled(), id);
        assert.equal(await page.locator("#shapeFill").isEnabled(), own === "shapeNoteDashes");
      }
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      for (const id of ["shapeNoFill", "shapeNoOutline", "shapeDashed"]) assert.ok(ids.includes(id), id);
      for (const size of [{ width: 1440, height: 1000 }, { width: 390, height: 800 }]) {
        await page.setViewportSize(size);
        const outside = await page.locator("#shapeLook").evaluate(form => {
          const box = form.getBoundingClientRect();
          return [...form.querySelectorAll("input, button")].filter(el => {
            const at = el.getBoundingClientRect();
            return at.left < box.left - 1 || at.right > box.right + 1 || at.width < 20;
          }).map(el => el.id);
        });
        assert.deepEqual(outside, [], `${lang} ${size.width}`);
        assert.ok(await page.locator("#engineCanvas").evaluate(el => el.clientHeight) >= 150, "the diagram has room");
      }
      // It works on the narrow screen too.
      await page.locator("#shapeNoFill").click();
      await page.locator("#shapeFillState").getByText(words.shapeNone!, { exact: true }).waitFor();
      await page.locator("#rosoomUndo:enabled").click();
      await holds(page, "shapeFill", "#fff0c0");
    }
    await page.setViewportSize({ width: 1440, height: 1000 });
    // The text box goes again: a saved diagram is opened with the two shapes it had.
    await page.locator(SCENE.list).nth(2).click();
    await page.locator("#rosoomDelete:enabled").click();
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();

    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    await closeDoc(page);
    await load(saved);
    for (const [id, want] of [["shapeTextColor", "#a00020"], ["shapeFill", "#fff0c0"], ["shapeOutline", "#0050c0"], ["shapeLineWidth", "2"]]) {
      await holds(page, id!, want!);
    }
    await page.locator(SCENE.list).nth(1).click();
    await holds(page, "shapeFill", "#d5e8d4");
    await page.locator(EDGE).first().click();
    for (const [id, want] of [["shapeOutline", "#108030"], ["shapeLineWidth", "3"], ["shapeDashed", "true"]]) {
      await holds(page, id!, want!);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " text without its own color on a dark page is Automatic until a color is chosen, black too", async t => {
    const { page, errors, load } = await openPorts(t);
    await closeDoc(page);
    // The first shape shows the page, the second one is light.
    const dark = portsDrawio.toString("utf8")
      .replace("<mxGraphModel ", '<mxGraphModel background="#1C1F24" ')
      .replace("fillColor=#dae8fc", "fillColor=none");
    assert.ok(dark.includes("#1C1F24") && dark.includes("fillColor=none"));
    await load(Buffer.from(dark));
    const state = page.locator("#shapeTextColorState");
    const says = (words: string) => page.waitForFunction(words =>
      document.getElementById("shapeTextColorState")?.textContent === words, words);
    for (const lang of ["ar", "en"] as const) {
      if (await page.evaluate(() => document.documentElement.lang) !== lang) {
        await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      }
      await page.locator(`html[lang="${lang}"]`).waitFor();
      await says(WORDS[lang]!.shapeColorAuto!);
      assert.ok(await state.isVisible());
    }
    const auto = WORDS.en!.shapeColorAuto!;
    // White, as the text is. A list of colors says nothing when the color it had is chosen,
    // so this is a shade next to it.
    await holds(page, "shapeTextColor", "#fefefe");
    const back = page.locator("#shapeAutoColor");
    assert.ok(await back.isDisabled());
    assert.ok((await auditIcons(page, "en")).some(icon => icon.id === "shapeAutoColor"));
    const was = await diagramRev(page);
    await paint(page, "shapeTextColor", "#000000");
    await says("");
    await holds(page, "shapeTextColor", "#000000");
    await isDiagramRev(page, was + 1);
    await page.locator("#rosoomUndo:enabled").click();
    await says(auto);
    await isDiagramRev(page, was + 2);
    await page.locator("#rosoomRedo:enabled").click();
    await says("");
    // The way back is one step too.
    await back.click();
    await says(auto);
    await holds(page, "shapeTextColor", "#fefefe");
    await isDiagramRev(page, was + 4);
    assert.ok(await back.isDisabled());
    await page.locator("#rosoomUndo:enabled").click();
    await says("");
    await isDiagramRev(page, was + 5);
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    assert.equal(saved.toString("utf8").split("fontColor=#000000").length, 2);
    await closeDoc(page);
    await load(saved);
    await holds(page, "shapeTextColor", "#000000");
    await says("");
    await page.locator(SCENE.list).nth(1).click();
    await says(auto);
    await holds(page, "shapeTextColor", "#010101");
    assert.deepEqual(errors, []);
  });

  test(name + " several shapes on a dark page get one text color, or Automatic, in one step each, and are saved", async t => {
    const { page, errors, load } = await openPorts(t);
    await closeDoc(page);
    // Both of the first are black on a light shape, but only the second says so. The third has
    // a red word.
    const words = "plain &lt;font color=&quot;#ff0000&quot;&gt;red&lt;/font&gt;";
    const xml = portsDrawio.toString("utf8")
      .replace("<mxGraphModel ", '<mxGraphModel background="#1C1F24" ')
      .replace("fillColor=#d5e8d4", "fontColor=#000000;fillColor=#d5e8d4")
      .replace("</root>", `<mxCell id="n3" value="${words}" style="text;html=1;" vertex="1" parent="1">` +
        '<mxGeometry x="80" y="320" width="160" height="60" as="geometry"/></mxCell></root>');
    assert.ok(xml.includes("#1C1F24") && xml.includes("fontColor=#000000") && xml.includes("n3"));
    await load(Buffer.from(xml), 3);
    const says = (words: string) => page.waitForFunction(words =>
      document.getElementById("shapeTextColorState")?.textContent === words, words);
    const { shapeColorAuto: auto, shapeMixed: mixed } = WORDS.en!;
    const shape = (at: number) => page.locator(SCENE.list).nth(at);
    const each = async (want: string[]) => {
      for (const [at, words] of want.entries()) {
        await shape(at).click();
        await says(words);
      }
    };
    const chosen = (count: number) => page.waitForFunction(
      count => document.querySelectorAll('#rosoomOutlineList button[aria-pressed="true"]').length === count, count);
    const all = async () => {
      await shape(0).click();
      for (const at of [1, 2]) await shape(at).click({ modifiers: ["ControlOrMeta"] });
      await chosen(3);
    };
    const start = [auto!, "", mixed!];
    await each(start);
    const back = page.locator("#shapeAutoColor");
    // Automatic black and chosen black are not the same.
    await shape(0).click();
    await shape(1).click({ modifiers: ["ControlOrMeta"] });
    await chosen(2);
    await says(mixed!);
    assert.ok(await back.isEnabled());
    await all();
    await says(mixed!);
    await holds(page, "shapeTextColor", "#010101");
    const was = await diagramRev(page);
    await paint(page, "shapeTextColor", "#00aa00");
    await says("");
    await holds(page, "shapeTextColor", "#00aa00");
    await isDiagramRev(page, was + 1);
    await page.locator("#rosoomUndo:enabled").click();
    await says(mixed!);
    await isDiagramRev(page, was + 2);
    await back.click();
    await says(auto!);
    await isDiagramRev(page, was + 3);
    assert.ok(await back.isDisabled());
    await page.locator("#rosoomUndo:enabled").click();
    await says(mixed!);
    await isDiagramRev(page, was + 4);
    await each(start);
    // The keys take back a change to all of them too, and a click on the button that turns
    // itself off.
    await watchStepKeys(page);
    await all();
    await paint(page, "shapeTextColor", "#00aa00");
    await says("");
    await isDiagramRev(page, was + 5);
    await pressStep(page, "Control+z");
    await says(mixed!);
    await isDiagramRev(page, was + 6);
    await back.click();
    await says(auto!);
    await isDiagramRev(page, was + 7);
    assert.ok(await back.isDisabled());
    await pressStep(page, "Control+z");
    await says(mixed!);
    await isDiagramRev(page, was + 8);
    await each(start);
    // A connector among them stays as it is.
    await all();
    await page.locator(EDGE).first().click({ modifiers: ["ControlOrMeta"] });
    await chosen(4);
    await back.click();
    await says(auto!);
    await isDiagramRev(page, was + 9);
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    assert.doesNotMatch(saved.toString("utf8"), /fontColor=#000000|#ff0000/i);
    await closeDoc(page);
    await load(saved, 3);
    await each([auto!, auto!, auto!]);
    assert.deepEqual(errors, []);
  });

  test(name + " the letters of a label: font, size, styles and side are one undo step each and are saved, in both languages", async t => {
    const { page, errors, load } = await openPorts(t);
    const press = (id: string) => () => page.locator("#" + id).click();
    const size = (text: string) => async () => {
      await page.locator("#shapeSize").click();
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.type(text);
      await page.keyboard.press("Enter");
    };
    const all = async (choices: [string, () => Promise<unknown>, string, string][]) => {
      for (const [id, choose, before, after] of choices) {
        await holds(page, id, before);
        const was = await diagramRev(page);
        await choose();
        await holds(page, id, after);
        await isDiagramRev(page, was + 1);
        await page.locator("#rosoomUndo:enabled").click();
        await holds(page, id, before);
        await page.locator("#rosoomRedo:enabled").click();
        await holds(page, id, after);
        await isDiagramRev(page, was + 3);
      }
    };
    const font = page.locator("#shapeFont");
    // The file names no font. This page has these two, and offers no other.
    await holds(page, "shapeFont", "");
    assert.deepEqual(await font.locator("option:enabled").evaluateAll(els => els.map(el => el.textContent)),
      ["Carlito", "Noto Naskh Arabic"]);
    await all([
      ["shapeFont", () => font.selectOption("Carlito"), "", "Carlito"],
      ["shapeFont", () => font.selectOption("Noto Naskh Arabic"), "Carlito", "Noto Naskh Arabic"],
      ["shapeSize", size("١٨"), "12", "18"],
      ["shapeSize", press("shapeSizeLarger"), "18", "20"],
      ["shapeSize", press("shapeSizeSmaller"), "20", "18"],
      ["shapeBold", press("shapeBold"), "false", "true"],
      ["shapeItalic", press("shapeItalic"), "false", "true"],
      ["shapeUnderline", press("shapeUnderline"), "false", "true"],
      ["shapeAlignLeft", press("shapeAlignLeft"), "false", "true"],
      ["shapeAlignRight", press("shapeAlignRight"), "false", "true"],
    ]);
    await holds(page, "shapeAlignLeft", "false");
    // A size a diagram cannot have is refused in words, and changes nothing.
    const was = await diagramRev(page);
    await size("300")();
    await holds(page, "shapeSize", "18");
    await page.getByText("Type a text size from 4 to 256.").first().waitFor({ state: "attached" });
    assert.equal(await diagramRev(page), was);

    await page.locator(EDGE).first().click();
    await all([
      ["shapeFont", () => font.selectOption("Carlito"), "", "Carlito"],
      ["shapeSize", size("16"), await page.locator("#shapeSize").inputValue(), "16"],
      ["shapeBold", press("shapeBold"), "false", "true"],
    ]);

    // What a label cannot have says why in its tooltip, in both languages.
    for (const lang of ["ar", "en"] as const) {
      if (await page.evaluate(() => document.documentElement.lang) !== lang) {
        await page.locator(`#langToggle[data-lang="${lang}"]`).click();
      }
      await page.locator(`html[lang="${lang}"]`).waitFor();
      const words = WORDS[lang]!;
      const why = async (id: string, reason: string) => {
        await page.locator(`#tip-${id} .tip-text`).getByText(words[reason]!).waitFor({ state: "attached" });
        assert.ok(await page.locator("#" + id).isDisabled(), id);
      };
      await page.locator(EDGE).first().click();
      for (const id of ["shapeAlignLeft", "shapeAlignCenter", "shapeAlignRight"]) await why(id, "shapeSideOff");
      await why("shapeJustify", "shapeJustifyOff");
      for (const id of ["shapeSizeSmaller", "shapeSizeLarger"]) await why(id, "shapeSizeStepLine");
      await page.locator("#shapeLookNote").getByText(words.shapeNoteAllWords!).waitFor();
      await page.locator(SCENE.list).first().click();
      await page.locator("#shapeAlignLeft:enabled").waitFor();
      assert.equal(await page.locator("#shapeAlignLeft").getAttribute("aria-label"), words.shapeAlignLeft);
      await why("shapeJustify", "shapeJustifyOff");
      const ids = (await auditIcons(page, lang)).map(icon => icon.id);
      for (const id of ["shapeBold", "shapeSizeLarger", "shapeAlignLeft", "rosoomSelectSeveral"]) assert.ok(ids.includes(id), id);
    }
    // They work on a narrow screen too.
    await page.setViewportSize({ width: 390, height: 800 });
    await press("shapeAlignCenter")();
    await holds(page, "shapeAlignCenter", "true");
    await press("shapeUnderline")();
    await holds(page, "shapeUnderline", "false");
    await font.selectOption("Carlito");
    await holds(page, "shapeFont", "Carlito");
    await page.setViewportSize({ width: 1440, height: 1000 });

    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    await closeDoc(page);
    await load(saved);
    for (const [id, want] of [["shapeFont", "Carlito"], ["shapeSize", "18"], ["shapeBold", "true"], ["shapeItalic", "true"], ["shapeUnderline", "false"], ["shapeAlignCenter", "true"]]) {
      await holds(page, id!, want!);
    }
    await page.locator(EDGE).first().click();
    for (const [id, want] of [["shapeFont", "Carlito"], ["shapeSize", "16"], ["shapeBold", "true"], ["shapeItalic", "false"]]) {
      await holds(page, id!, want!);
    }
    assert.deepEqual(errors, []);
  });

  test(name + " several objects of a diagram get their letters together: mouse, list, narrow screen, one undo, saved", async t => {
    const { page, errors, load } = await openPorts(t);
    // One font this page does not have, and another size.
    const xml = portsDrawio.toString().replace('fillColor=#dae8fc;', 'fontFamily=Georgia;fontSize=20;fillColor=#dae8fc;');
    assert.notEqual(xml, portsDrawio.toString());
    await closeDoc(page);
    await load(Buffer.from(xml));
    await holds(page, "shapeFont", "Georgia");
    await page.locator("#shapeFont option:checked").getByText("Georgia (saved, not shown)").waitFor({ state: "attached" });
    await page.locator("#shapeFontNote").getByText("Georgia is saved in the file").waitFor();

    // Shift and a press on the page take the other shape too.
    await page.locator(SCENE.list).nth(1).click();
    await waitNum(page, SCENE.box, SCENE.at + "x", 380);
    const box = (await page.locator(SCENE.box).boundingBox())!;
    const middle = [box.x + box.width / 2, box.y + box.height / 2] as const;
    await page.locator(SCENE.list).first().click();
    await waitNum(page, SCENE.box, SCENE.at + "x", 80);
    const chosen = (count: number) => page.waitForFunction(
      count => document.querySelectorAll('#rosoomOutlineList button[aria-pressed="true"]').length === count, count);
    await page.keyboard.down("Shift");
    await page.mouse.click(...middle);
    await page.keyboard.up("Shift");
    await chosen(2);
    await page.locator("#diagramBounds").getByText("Selected objects: 2").waitFor();
    assert.equal(await page.locator(".scene-also-frame").count(), 1);
    assert.ok(await page.locator("#rosoomDelete").isDisabled() && await page.locator("#rosoomEditText").isDisabled());
    // What they do not share is shown as different.
    await holds(page, "shapeFont", "-");
    await holds(page, "shapeSize", "12+");
    await page.locator("#shapeFillState").getByText(WORDS.en!.shapeMixed!).waitFor();
    // Each gets the next size of its own, in one step.
    const was = await diagramRev(page);
    await page.locator("#shapeSizeLarger").click();
    await holds(page, "shapeSize", "14+");
    await isDiagramRev(page, was + 1);
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeSize", "12+");
    await chosen(2);

    // The connector too, from the list. The side is only for the two shapes.
    await page.locator(EDGE).first().click({ modifiers: ["ControlOrMeta"] });
    await chosen(3);
    await page.locator('#rosoomSelectedCount[role="status"]').getByText("Selected objects: 3").waitFor({ state: "attached" });
    await page.locator("#shapeLookNote").getByText(WORDS.en!.shapeNoteAllWords!).waitFor();
    await page.locator("#shapeLookNote").getByText(WORDS.en!.shapeNoteSizeStep!).waitFor();
    // The connector has a frame on the page as well.
    const line = (await page.locator(".scene-also-frame[data-edge-id]").boundingBox())!;
    assert.ok(line.width > 100 && line.height >= 10, JSON.stringify(line));
    await page.locator("#shapeAlignRight").click();
    await holds(page, "shapeAlignRight", "true");
    await page.locator("#pdfViewport").focus();
    await page.keyboard.press("Control+b");
    await holds(page, "shapeBold", "true");
    await isDiagramRev(page, was + 4);
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeBold", "false");
    await page.locator("#rosoomRedo:enabled").click();
    await holds(page, "shapeBold", "true");
    // Of the three, one is changed alone: then it is mixed.
    await page.locator(SCENE.list).nth(1).click();
    await chosen(1);
    await page.locator("#shapeBold").click();
    await holds(page, "shapeBold", "false");

    // A finger has no Shift key: a button says that each press adds.
    await page.setViewportSize({ width: 390, height: 800 });
    await page.locator("#rosoomSelectSeveral").click();
    await holds(page, "rosoomSelectSeveral", "true");
    await page.locator(SCENE.list).first().click();
    await chosen(2);
    await holds(page, "shapeBold", "mixed");
    await page.locator("#shapeItalic").click();
    await holds(page, "shapeItalic", "true");
    await page.locator("#rosoomSelectSeveral").click();
    await page.locator(SCENE.list).first().click();
    await chosen(1);
    await page.setViewportSize({ width: 1440, height: 1000 });

    // The font of the file is still named there.
    const [file] = await Promise.all([page.waitForEvent("download"), page.locator("#btnSaveTop").click()]);
    const saved = await readDownload(file);
    assert.match(saved.toString(), /fontFamily=Georgia;/);
    await closeDoc(page);
    await load(saved);
    for (const [id, want] of [["shapeFont", "Georgia"], ["shapeSize", "20"], ["shapeBold", "true"], ["shapeItalic", "true"], ["shapeAlignRight", "true"]]) {
      await holds(page, id!, want!);
    }
    await page.locator(SCENE.list).nth(1).click();
    for (const [id, want] of [["shapeBold", "false"], ["shapeItalic", "true"], ["shapeAlignRight", "true"]]) await holds(page, id!, want!);
    await page.locator(EDGE).first().click();
    for (const [id, want] of [["shapeBold", "true"], ["shapeItalic", "false"]]) await holds(page, id!, want!);
    assert.deepEqual(errors, []);
  });

  test(name + " a shape of a diagram gets its look while its text is typed or composed, and is moved right after", async t => {
    const { page, errors } = await openPorts(t);
    await page.evaluate(() => {
      const seen = Object.assign(window as unknown as { __left: string[] }, { __left: [] }).__left;
      window.addEventListener("keydown", ev => {
        if (ev.ctrlKey && /^Key[BIU]$/.test(ev.code) && !ev.defaultPrevented) seen.push(ev.code);
      });
    });
    const text = await openText(page);
    const old = await text.inputValue();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.type(" one");
    for (const [key, id] of [["b", "shapeBold"], ["i", "shapeItalic"], ["u", "shapeUnderline"]] as const) {
      await page.keyboard.press("Control+" + key);
      await holds(page, id, "true");
      assert.ok(await text.evaluate(el => el === document.activeElement), "the caret stays in the text");
    }
    // The field shows the letters as they are drawn.
    await page.waitForFunction(() => {
      const style = getComputedStyle(document.querySelector("#sceneText")!);
      return Number(style.fontWeight) >= 600 && style.fontStyle === "italic";
    });
    await page.keyboard.type(" two");
    const compose = (kind: string, data: string) => text.evaluate((el, [kind, data]) => {
      const area = el as HTMLTextAreaElement;
      if (kind === "input") area.setRangeText(data!, area.selectionStart, area.selectionEnd, "end");
      el.dispatchEvent(kind === "input"
        ? new InputEvent("input", { data, isComposing: true, bubbles: true, inputType: "insertCompositionText" })
        : new CompositionEvent(kind!, { data, bubbles: true }));
    }, [kind, data] as const);
    await compose("compositionstart", "");
    await compose("input", " كلمة");
    assert.ok(await text.evaluate(el => !el.dispatchEvent(new KeyboardEvent("keydown", {
      key: "b", code: "KeyB", ctrlKey: true, isComposing: true, bubbles: true, cancelable: true,
    }))), "the browser does not get the key");
    await holds(page, "shapeBold", "false");
    assert.equal(await text.inputValue(), old + " one two كلمة", "the word is still there");
    await compose("compositionend", " كلمة");
    assert.deepEqual(await page.evaluate(() => (window as unknown as { __left: string[] }).__left), []);

    // A look is chosen with the text still open. All of the text is kept.
    await paint(page, "shapeFill", "#fff0c0");
    await holds(page, "shapeFill", "#fff0c0");
    await page.locator(SCENE.list).first().getByText(old + " one two كلمة").waitFor();
    // The object can be moved right after, and each of the three is an undo step of its own.
    const x = await num(page, SCENE.box, SCENE.at + "x");
    await dragBy(page, SCENE.box, 60, 20);
    await page.waitForFunction(([box, at, x]) =>
      Number(document.querySelector(box as string)?.getAttribute(at as string)) > (x as number) + 10, [SCENE.box, SCENE.at + "x", x] as const);
    await page.locator("#rosoomUndo:enabled").click();
    await waitNum(page, SCENE.box, SCENE.at + "x", x);
    await holds(page, "shapeFill", "#fff0c0");
    await page.locator("#rosoomUndo:enabled").click();
    await holds(page, "shapeFill", "#dae8fc");
    await page.locator(SCENE.list).first().getByText(old + " one two كلمة").waitFor();
    // With the text open again and a new size, it can still be sized and turned.
    await openText(page);
    await page.keyboard.press("Control+b");
    await holds(page, "shapeBold", "true");
    await page.locator("#sceneText:focus").waitFor();
    const [w, angle] = [await num(page, SCENE.box, SCENE.at + "w"), await num(page, SCENE.box, SCENE.at + "angle")];
    await dragBy(page, "#rosoomResizeHandle", 50, 20);
    await page.waitForFunction(([box, at, w]) =>
      Number(document.querySelector(box as string)?.getAttribute(at as string)) > (w as number) + 10, [SCENE.box, SCENE.at + "w", w] as const);
    await openText(page);
    await page.keyboard.press("Control+u");
    await holds(page, "shapeUnderline", "false");
    await dragBy(page, "#rosoomRotateHandle", 60, 30);
    await page.waitForFunction(([box, at, angle]) =>
      Number(document.querySelector(box as string)?.getAttribute(at as string)) !== angle, [SCENE.box, SCENE.at + "angle", angle] as const);
    await page.locator(SCENE.list).first().getByText(old + " one two كلمة").waitFor();
    assert.deepEqual(errors, []);
  });

  test(name + " Ctrl+S saves a line width that is still typed, and Recover edits brings a lost look back", async t => {
    const { page, errors } = await openPorts(t);
    await typeWidth(page, "7");
    const [file] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("ControlOrMeta+s")]);
    assert.match((await readDownload(file)).toString(), /strokeWidth=7;/);
    const start = await diagramRev(page);
    await holdWorker(page);
    await paint(page, "shapeFill", "#fff0c0");
    const lost = await page.evaluate(() => (window as unknown as { __break: () => number }).__break());
    assert.ok(lost > 0, "an edit was on its way");
    // Only typed text goes on by itself. The document does not have the colour yet.
    await page.locator("#engineRecover").waitFor();
    await holds(page, "shapeFill", "#dae8fc");
    await page.locator("#engineRecover").click();
    await holds(page, "shapeFill", "#fff0c0");
    await isDiagramRev(page, start + 1);
    await holds(page, "shapeLineWidth", "7");
    await page.locator("#shapeNoFill:enabled").click();
    await isDiagramRev(page, start + 2);
    assert.deepEqual(errors, []);
  });

  test(name + " the look of a locked shape and of a picture says in both languages why it stays", async t => {
    const { page, errors } = await openPorts(t);
    await closeDoc(page);
    const note = page.locator("#shapeLookNote");
    const says = async (key: string) => {
      for (const lang of ["ar", "en"] as const) {
        if (await page.evaluate(() => document.documentElement.lang) !== lang) {
          await page.locator(`#langToggle[data-lang="${lang}"]`).click();
        }
        await note.getByText(WORDS[lang]![key]!, { exact: true }).waitFor();
      }
      for (const id of [
        "shapeTextColor", "shapeFill", "shapeNoFill", "shapeOutline", "shapeNoOutline", "shapeLineWidth", "shapeDashed", "shapeAutoColor",
        "shapeFont", "shapeSize", "shapeSizeLarger", "shapeBold", "shapeItalic", "shapeUnderline", "shapeAlignLeft", "shapeJustify",
      ]) {
        assert.ok(await page.locator("#" + id).isDisabled(), id);
      }
    };
    const layer = '<mxCell id="1" parent="0"/>';
    const xml = portsDrawio.toString();
    assert.ok(xml.includes(layer));
    await page.locator("#fileInput").setInputFiles({
      name: "locked.drawio", mimeType: "application/vnd.jgraph.mxfile",
      buffer: Buffer.from(xml.replace(layer, '<mxCell id="1" parent="0" style="locked=1;"/>')),
    });
    await page.locator('#rosoomEditor[data-rosoom-nodes="2"]').waitFor();
    for (const list of [SCENE.list, EDGE]) {
      await page.locator(list).first().click();
      await says("shapeNoteLocked");
    }
    await closeDoc(page);
    await page.locator("#fileInput").setInputFiles({ name: "remote.svg", mimeType: "image/svg+xml", buffer: INERT_REMOTE_SVG });
    await page.locator("#rosoomReadOnlySvgBanner").waitFor();
    await says("shapeNoteViewOnly");
    assert.deepEqual(errors, []);
  });
}
