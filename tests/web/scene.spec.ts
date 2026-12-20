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

for (const engine of [chromium, firefox, webkit]) {
  const name = engine.name();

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
      prev => Number(document.querySelector("#rosoomSelectionOverlay")?.getAttribute("data-node-x")) >= prev + 35,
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
    await page.locator("#rosoomLabelInput").fill(arabicLabel);
    await page.locator("#rosoomLabelApply").click();
    await page.locator("#rosoomOutlineList").getByText(arabicLabel).waitFor();

    // One-step undo reverts the label, redo restores it.
    await page.locator("#rosoomUndo").click();
    await page.waitForFunction(lbl => !document.querySelector("#rosoomOutlineList")?.textContent?.includes(lbl), arabicLabel);
    await page.locator("#rosoomRedo").click();
    await page.locator("#rosoomOutlineList").getByText(arabicLabel).waitFor();

    // Connect node 2 -> node 3 via keyboard-accessible port button too.
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(1).locator("button").click();
    await page.locator("#rosoomConnectBtn").click();
    await page.locator('#rosoomOutlineList .scene-outline-item[data-target-kind="node"]').nth(2).locator("button").click();
    await page.locator("#rosoomConnectBtn").click();
    await page.locator('#rosoomEditor[data-rosoom-edges="3"]').waitFor();

    // Save .drawio copy and single-page .svg export.
    const [drawioDl] = await Promise.all([
      page.waitForEvent("download"),
      page.locator("#rosoomSaveDrawio").click(),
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
    await page.locator("#rosoomOutlineList").getByText(arabicLabel).waitFor();
    await closeDoc(page);

    // Security: inert SVG with remote image loads read-only with zero external fetches.
    await page.locator("#fileInput").setInputFiles({
      name: "remote.svg",
      mimeType: "image/svg+xml",
      buffer: INERT_REMOTE_SVG,
    });
    await page.locator("#rosoomReadOnlySvgBanner").waitFor();
    await page.locator('#enginePanel[data-engine-status="ready"]:not([data-engine-frames="0"])').waitFor();
    await closeDoc(page);

    // Security: SVG containing <script> is rejected closed without executing script.
    await page.locator("#fileInput").setInputFiles({
      name: "evil.svg",
      mimeType: "image/svg+xml",
      buffer: SCRIPT_SVG,
    });
    await page.waitForTimeout(300);
    assert.equal(await page.evaluate(() => (window as unknown as { __xss?: number }).__xss), undefined);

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
}
